use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use rmux_core::command_parser::CommandParser;
use rmux_proto::{
    AttachSessionRequest, ControlMode, KillSessionRequest, NewSessionRequest, Request, Response,
    SessionName, TerminalSize, WaitForMode, WaitForRequest,
};
use tokio::sync::mpsc;

use super::*;
use crate::control::{ControlModeUpgrade, ControlServerEvent, CONTROL_SERVER_EVENT_CAPACITY};
use crate::outer_terminal::OuterTerminalContext;

#[tokio::test]
async fn control_queue_attach_rejects_recreated_same_name_session() {
    let handler = RequestHandler::new();
    let requester_pid = 93_771;
    let session_name = SessionName::new("control-queue-attach-aba").expect("valid session name");
    create_session(&handler, session_name.clone()).await;
    let original_session_id = session_id(&handler, &session_name).await;
    let request = Request::AttachSession(AttachSessionRequest {
        target: session_name.clone(),
    });
    let outcome = handler.dispatch(requester_pid, request.clone()).await;
    assert_eq!(
        outcome
            .attach
            .as_ref()
            .expect("unmanaged requester receives attach upgrade")
            .session_id,
        original_session_id
    );

    let (control_id, _control_events) = register_control(&handler, requester_pid).await;
    let killed = handler
        .handle(Request::KillSession(KillSessionRequest {
            target: session_name.clone(),
            kill_all_except_target: false,
            clear_alerts: false,
            kill_group: false,
        }))
        .await;
    assert!(matches!(killed, Response::KillSession(_)), "{killed:?}");
    create_session(&handler, session_name.clone()).await;
    let replacement_session_id = session_id(&handler, &session_name).await;
    assert_ne!(replacement_session_id, original_session_id);

    let error = handler
        .control_queue_action_from_outcome(requester_pid, control_id, request, outcome)
        .await
        .expect_err("stale attach identity must not bind the recreated session");
    assert_eq!(error, RmuxError::SessionNotFound(session_name.to_string()));
    {
        let state = handler.state.lock().await;
        assert_eq!(
            state
                .sessions
                .session(&session_name)
                .expect("replacement session survives")
                .last_attached_at(),
            None,
            "the stale outcome must be rejected before touching the replacement"
        );
    }
    let active_control = handler.active_control.lock().await;
    let active = active_control
        .by_pid
        .get(&requester_pid)
        .expect("control client remains registered");
    assert_eq!(active.session_name, None);
    assert_eq!(active.session_id, None);
}

#[tokio::test]
async fn control_queue_stops_when_its_registration_disappears() {
    let handler = RequestHandler::new();
    let requester_pid = 93_772;
    let wait_channel = "control-queue-registration-disappears";
    let (control_id, _control_events) = register_control(&handler, requester_pid).await;
    let commands = CommandParser::new()
        .parse(&format!(
            "wait-for {wait_channel} ; set-environment -g CONTROL_QUEUE_GONE mutated"
        ))
        .expect("control commands parse");
    let queued_handler = handler.clone();
    let queued = tokio::spawn(async move {
        queued_handler
            .execute_control_commands_identity(requester_pid, control_id, commands)
            .await
    });
    wait_for_waiter(&handler, wait_channel).await;

    handler.finish_control(requester_pid, control_id).await;
    signal_waiter(&handler, wait_channel).await;

    let result = queued.await.expect("control queue joins");
    assert!(
        result.error.is_some(),
        "missing registration must fail closed"
    );
    let state = handler.state.lock().await;
    assert_eq!(state.environment.global_value("CONTROL_QUEUE_GONE"), None);
}

#[tokio::test]
async fn control_queue_stops_when_the_same_pid_is_registered_again() {
    let handler = RequestHandler::new();
    let requester_pid = 93_773;
    let wait_channel = "control-queue-registration-reused";
    let (old_control_id, _old_events) = register_control(&handler, requester_pid).await;
    let commands = CommandParser::new()
        .parse(&format!(
            "wait-for {wait_channel} ; set-environment -g CONTROL_QUEUE_REUSED mutated"
        ))
        .expect("control commands parse");
    let queued_handler = handler.clone();
    let queued = tokio::spawn(async move {
        queued_handler
            .execute_control_commands_identity(requester_pid, old_control_id, commands)
            .await
    });
    wait_for_waiter(&handler, wait_channel).await;

    let (replacement_control_id, _replacement_events) =
        register_control(&handler, requester_pid).await;
    assert_ne!(replacement_control_id, old_control_id);
    signal_waiter(&handler, wait_channel).await;

    let result = queued.await.expect("control queue joins");
    assert!(
        result.error.is_some(),
        "replacement registration must fail closed"
    );
    let state = handler.state.lock().await;
    assert_eq!(state.environment.global_value("CONTROL_QUEUE_REUSED"), None);
    drop(state);
    let active_control = handler.active_control.lock().await;
    let replacement = active_control
        .by_pid
        .get(&requester_pid)
        .expect("replacement remains registered");
    assert_eq!(replacement.id, replacement_control_id);
    assert_eq!(replacement.session_name, None);
}

#[tokio::test]
async fn stale_control_queue_cannot_apply_parse_time_assignments_to_reused_pid() {
    let handler = RequestHandler::new();
    let requester_pid = 93_774;
    let (old_control_id, _old_events) = register_control(&handler, requester_pid).await;
    let (replacement_control_id, _replacement_events) =
        register_control(&handler, requester_pid).await;
    assert_ne!(replacement_control_id, old_control_id);
    let commands = CommandParser::new()
        .parse("CONTROL_QUEUE_PARSE=mutated list-sessions")
        .expect("control commands parse");

    let result = handler
        .execute_control_commands_identity(requester_pid, old_control_id, commands)
        .await;

    assert!(result.error.is_some(), "stale assignment must fail closed");
    let state = handler.state.lock().await;
    assert_eq!(state.environment.global_value("CONTROL_QUEUE_PARSE"), None);
}

#[tokio::test]
async fn stale_control_queue_cannot_resolve_the_reused_pid_as_its_client() {
    let handler = RequestHandler::new();
    let requester_pid = 93_777;
    let (old_control_id, _old_events) = register_control(&handler, requester_pid).await;
    let (replacement_control_id, _replacement_events) =
        register_control(&handler, requester_pid).await;
    assert_ne!(replacement_control_id, old_control_id);

    let error = with_control_queue_identity(
        ControlClientIdentity::new(requester_pid, old_control_id),
        handler.resolve_target_managed_client(requester_pid, Some("="), "switch-client"),
    )
    .await
    .expect_err("stale queue must not resolve the replacement as its own client");

    assert!(matches!(error, RmuxError::Server(_)));
    assert_replacement_control_is_unbound(&handler, requester_pid, replacement_control_id).await;
}

#[tokio::test]
async fn stale_attach_outcome_cannot_bind_a_reused_control_pid() {
    let handler = RequestHandler::new();
    let requester_pid = 93_775;
    let session_name =
        SessionName::new("control-outcome-attach-pid-aba").expect("valid session name");
    create_session(&handler, session_name.clone()).await;
    let request = Request::AttachSession(AttachSessionRequest {
        target: session_name.clone(),
    });
    let outcome = handler.dispatch(requester_pid, request.clone()).await;
    let (old_control_id, _old_events) = register_control(&handler, requester_pid).await;
    let (replacement_control_id, _replacement_events) =
        register_control(&handler, requester_pid).await;

    let error = handler
        .control_queue_action_from_outcome(requester_pid, old_control_id, request, outcome)
        .await
        .expect_err("stale attach outcome must reject the replacement registration");
    assert!(matches!(error, RmuxError::Server(_)));
    let state = handler.state.lock().await;
    assert_eq!(
        state
            .sessions
            .session(&session_name)
            .expect("session survives")
            .last_attached_at(),
        None
    );
    drop(state);
    assert_replacement_control_is_unbound(&handler, requester_pid, replacement_control_id).await;
}

#[tokio::test]
async fn stale_new_session_outcome_cannot_bind_a_reused_control_pid() {
    let handler = RequestHandler::new();
    let requester_pid = 93_776;
    let session_name = SessionName::new("control-outcome-new-pid-aba").expect("valid session name");
    let request = Request::NewSession(NewSessionRequest {
        session_name: session_name.clone(),
        detached: false,
        size: Some(TerminalSize { cols: 80, rows: 24 }),
        environment: None,
    });
    let outcome = handler.dispatch(requester_pid, request.clone()).await;
    let (old_control_id, _old_events) = register_control(&handler, requester_pid).await;
    let (replacement_control_id, _replacement_events) =
        register_control(&handler, requester_pid).await;

    let error = handler
        .control_queue_action_from_outcome(requester_pid, old_control_id, request, outcome)
        .await
        .expect_err("stale new-session outcome must reject the replacement registration");
    assert!(matches!(error, RmuxError::Server(_)));
    let state = handler.state.lock().await;
    assert_eq!(
        state
            .sessions
            .session(&session_name)
            .expect("new session survives")
            .last_attached_at(),
        None
    );
    drop(state);
    assert_replacement_control_is_unbound(&handler, requester_pid, replacement_control_id).await;
}

async fn create_session(handler: &RequestHandler, session_name: SessionName) {
    let response = handler
        .handle(Request::NewSession(NewSessionRequest {
            session_name,
            detached: true,
            size: Some(TerminalSize { cols: 80, rows: 24 }),
            environment: None,
        }))
        .await;
    assert!(matches!(response, Response::NewSession(_)), "{response:?}");
}

async fn session_id(handler: &RequestHandler, session_name: &SessionName) -> rmux_proto::SessionId {
    let state = handler.state.lock().await;
    state
        .sessions
        .session(session_name)
        .expect("session exists")
        .id()
}

async fn register_control(
    handler: &RequestHandler,
    requester_pid: u32,
) -> (u64, mpsc::Receiver<ControlServerEvent>) {
    let (event_tx, event_rx) = mpsc::channel::<ControlServerEvent>(CONTROL_SERVER_EVENT_CAPACITY);
    let control_id = handler
        .register_control_with_closing(
            requester_pid,
            ControlModeUpgrade {
                initial_command_count: 0,
                mode: ControlMode::Plain,
                terminal_context: OuterTerminalContext::default(),
            },
            event_tx,
            Arc::new(AtomicBool::new(false)),
        )
        .await;
    (control_id, event_rx)
}

async fn wait_for_waiter(handler: &RequestHandler, channel: &str) {
    for _ in 0..200 {
        if handler.wait_for_counts(channel).0 == 1 {
            return;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.wait_for_counts(channel).0, 1);
}

async fn signal_waiter(handler: &RequestHandler, channel: &str) {
    let response = handler
        .handle(Request::WaitFor(WaitForRequest {
            channel: channel.to_owned(),
            mode: WaitForMode::Signal,
        }))
        .await;
    assert!(matches!(response, Response::WaitFor(_)), "{response:?}");
}

async fn assert_replacement_control_is_unbound(
    handler: &RequestHandler,
    requester_pid: u32,
    replacement_control_id: u64,
) {
    let active_control = handler.active_control.lock().await;
    let replacement = active_control
        .by_pid
        .get(&requester_pid)
        .expect("replacement remains registered");
    assert_eq!(replacement.id, replacement_control_id);
    assert_eq!(replacement.session_name, None);
    assert_eq!(replacement.session_id, None);
}
