use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use rmux_proto::{
    AttachSessionRequest, ControlMode, KillSessionRequest, NewSessionRequest, Request, Response,
    SessionName, TerminalSize,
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

    let _control_events = register_control(&handler, requester_pid).await;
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
        .control_queue_action_from_outcome(requester_pid, request, outcome)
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
) -> mpsc::Receiver<ControlServerEvent> {
    let (event_tx, event_rx) = mpsc::channel::<ControlServerEvent>(CONTROL_SERVER_EVENT_CAPACITY);
    handler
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
    event_rx
}
