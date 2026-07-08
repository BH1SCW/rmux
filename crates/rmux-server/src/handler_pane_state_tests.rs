use std::time::Duration;

use super::RequestHandler;
use crate::pane_state_journal::{PaneStateChange, PANE_STATE_JOURNAL_CAPACITY};
use rmux_core::{events::SubscriptionLimits, PaneId};
use rmux_proto::{
    KillSessionRequest, KillWindowRequest, NewSessionRequest, NewWindowRequest, PaneKillRequest,
    PaneStateClosedReason, PaneStateCursorRequest, PaneStateEventDto, PaneTarget, PaneTargetRef,
    Request, Response, RmuxError, SessionName, SubscribePaneStateRequest, TerminalSize,
    WindowTarget,
};

fn session_name(value: &str) -> SessionName {
    SessionName::new(value).expect("valid session name")
}

async fn create_session_with_pane(
    handler: &RequestHandler,
    name: &str,
) -> (SessionName, PaneTarget, PaneId) {
    let session = session_name(name);
    let response = handler
        .handle(Request::NewSession(NewSessionRequest {
            session_name: session.clone(),
            detached: true,
            size: Some(TerminalSize { cols: 80, rows: 24 }),
            environment: None,
        }))
        .await;
    assert!(matches!(response, Response::NewSession(_)), "{response:?}");

    let target = PaneTarget::new(session.clone(), 0);
    let pane_id = {
        let state = handler.state.lock().await;
        state
            .sessions
            .session(&session)
            .and_then(|session| session.window_at(0))
            .and_then(|window| window.pane(0))
            .map(|pane| pane.id())
            .expect("initial pane exists")
    };
    (session, target, pane_id)
}

async fn subscribe(
    handler: &RequestHandler,
    connection_id: u64,
    target: PaneTarget,
    include_title: bool,
    include_options: bool,
) -> rmux_proto::PaneStateSubscriptionId {
    match handler
        .handle_subscribe_pane_state(
            connection_id,
            SubscribePaneStateRequest {
                target: PaneTargetRef::slot(target),
                include_title,
                include_options,
                include_foreground: false,
            },
        )
        .await
    {
        Response::SubscribePaneState(response) => response.subscription_id,
        response => panic!("subscribe-pane-state failed: {response:?}"),
    }
}

async fn read_cursor(
    handler: &RequestHandler,
    connection_id: u64,
    subscription_id: rmux_proto::PaneStateSubscriptionId,
    after_revision: u64,
) -> Response {
    handler
        .handle_pane_state_cursor(
            connection_id,
            PaneStateCursorRequest {
                subscription_id,
                after_revision,
                wait: false,
                max_events: Some(16),
            },
        )
        .await
}

async fn read_cursor_waiting(
    handler: &RequestHandler,
    connection_id: u64,
    subscription_id: rmux_proto::PaneStateSubscriptionId,
    after_revision: u64,
) -> Response {
    handler
        .handle_pane_state_cursor(
            connection_id,
            PaneStateCursorRequest {
                subscription_id,
                after_revision,
                wait: true,
                max_events: Some(16),
            },
        )
        .await
}

#[tokio::test]
async fn pane_state_cursor_delivers_matching_pane_events_with_global_revisions() {
    let handler = RequestHandler::new();
    let (_session, target, pane_id) =
        create_session_with_pane(&handler, "pane-state-revisions").await;
    let subscription_id = subscribe(&handler, 91, target, true, true).await;

    handler.record_pane_state_change(
        pane_id,
        Some(1),
        PaneStateChange::TitleChanged {
            old: "old".to_owned(),
            new: "new".to_owned(),
        },
    );
    handler.record_pane_state_change(
        PaneId::new(999),
        Some(1),
        PaneStateChange::TitleChanged {
            old: "other-old".to_owned(),
            new: "other-new".to_owned(),
        },
    );
    handler.record_pane_state_change(
        pane_id,
        Some(1),
        PaneStateChange::OptionSet {
            name: "@agent.kind".to_owned(),
            old: None,
            new: "assistant".to_owned(),
        },
    );

    match read_cursor(&handler, 91, subscription_id, 0).await {
        Response::PaneStateCursor(response) => {
            assert_eq!(response.next_revision, 3);
            assert_eq!(response.events.len(), 2);
            assert!(matches!(
                &response.events[0],
                PaneStateEventDto::TitleChanged {
                    revision: 1,
                    pane_id: event_pane_id,
                    new_title,
                    ..
                } if *event_pane_id == pane_id && new_title == "new"
            ));
            assert!(matches!(
                &response.events[1],
                PaneStateEventDto::OptionSet {
                    revision: 3,
                    pane_id: event_pane_id,
                    name,
                    new_value,
                    ..
                } if *event_pane_id == pane_id
                    && name == "@agent.kind"
                    && new_value == "assistant"
            ));
        }
        response => panic!("pane-state cursor failed: {response:?}"),
    }
}

#[tokio::test]
async fn pane_state_cursor_lag_returns_rebased_snapshot() {
    let handler = RequestHandler::new();
    let (_session, target, pane_id) = create_session_with_pane(&handler, "pane-state-lag").await;
    let subscription_id = subscribe(&handler, 92, target, true, false).await;

    for index in 0..=PANE_STATE_JOURNAL_CAPACITY {
        handler.record_pane_state_change(
            pane_id,
            Some(1),
            PaneStateChange::TitleChanged {
                old: index.to_string(),
                new: (index + 1).to_string(),
            },
        );
    }

    match read_cursor(&handler, 92, subscription_id, 0).await {
        Response::PaneStateLag(response) => {
            assert_eq!(response.subscription_id, subscription_id);
            assert_eq!(response.missed_from_revision, 0);
            assert!(response.resume_revision > 0);
            assert_eq!(
                response.snapshot.revision,
                (PANE_STATE_JOURNAL_CAPACITY + 1) as u64
            );
            assert!(response.snapshot.title.is_some());
        }
        response => panic!("expected pane-state lag response, got {response:?}"),
    }
}

#[tokio::test]
async fn pane_state_closed_reason_variants_are_delivered_before_end_of_stream() {
    let handler = RequestHandler::new();
    let (_session, target, pane_id) = create_session_with_pane(&handler, "pane-state-closed").await;
    let subscription_id = subscribe(&handler, 93, target, false, false).await;

    for reason in [
        PaneStateClosedReason::Exited,
        PaneStateClosedReason::DiedKept,
        PaneStateClosedReason::Killed,
    ] {
        handler.record_pane_state_change(pane_id, Some(1), PaneStateChange::Closed { reason });
    }

    match read_cursor(&handler, 93, subscription_id, 0).await {
        Response::PaneStateCursor(response) => {
            let reasons = response
                .events
                .iter()
                .map(|event| match event {
                    PaneStateEventDto::Closed { reason, .. } => *reason,
                    event => panic!("expected closed event, got {event:?}"),
                })
                .collect::<Vec<_>>();
            assert_eq!(
                reasons,
                vec![
                    PaneStateClosedReason::Exited,
                    PaneStateClosedReason::DiedKept,
                    PaneStateClosedReason::Killed,
                ]
            );
        }
        response => panic!("pane-state cursor failed: {response:?}"),
    }

    match read_cursor(&handler, 93, subscription_id, 3).await {
        Response::Error(error) => assert!(
            matches!(error.error, RmuxError::Server(message) if message == "subscription not found")
        ),
        response => panic!("closed subscription should be forgotten, got {response:?}"),
    }
}

#[tokio::test]
async fn pane_state_wait_cursor_advances_past_filtered_events_on_timeout() {
    let handler = RequestHandler::new();
    let (_session, target, pane_id) =
        create_session_with_pane(&handler, "pane-state-filtered-wait").await;
    let subscription_id = subscribe(&handler, 94, target, false, false).await;
    let after_revision = handler
        .pane_state_journal
        .lock()
        .expect("pane-state journal lock should not be poisoned")
        .current_revision();

    handler.record_pane_state_change(
        pane_id,
        Some(1),
        PaneStateChange::OptionSet {
            name: "@agent.kind".to_owned(),
            old: None,
            new: "assistant".to_owned(),
        },
    );
    let expected_revision = handler
        .pane_state_journal
        .lock()
        .expect("pane-state journal lock should not be poisoned")
        .current_revision();
    assert_eq!(expected_revision, after_revision.saturating_add(1));

    match read_cursor_waiting(&handler, 94, subscription_id, after_revision).await {
        Response::PaneStateCursor(response) => {
            assert!(
                response.events.is_empty(),
                "filtered wait must stay empty, got {:?}",
                response.events
            );
            assert!(
                response.next_revision >= expected_revision,
                "filtered wait must advance at least past the filtered event: got {}, expected at least {}",
                response.next_revision,
                expected_revision
            );
        }
        response => panic!("pane-state wait cursor failed: {response:?}"),
    }
}

#[tokio::test]
async fn pane_state_subscriptions_obey_connection_limits() {
    let handler = RequestHandler::with_owner_uid_and_subscription_limits(
        0,
        SubscriptionLimits::new(1, 16, 16, Duration::from_secs(60)),
    );
    let (_session, target, _pane_id) =
        create_session_with_pane(&handler, "pane-state-subscription-limit").await;
    let _subscription_id = subscribe(&handler, 98, target.clone(), false, false).await;

    match handler
        .handle_subscribe_pane_state(
            98,
            SubscribePaneStateRequest {
                target: PaneTargetRef::slot(target),
                include_title: true,
                include_options: true,
                include_foreground: false,
            },
        )
        .await
    {
        Response::Error(error) => assert!(
            error
                .error
                .to_string()
                .contains("pane state subscription limit exceeded for connection"),
            "{error:?}"
        ),
        response => panic!("second pane-state subscription should hit the limit: {response:?}"),
    }
}

#[tokio::test]
async fn kill_session_emits_closed_for_pane_state_subscribers() {
    let handler = RequestHandler::new();
    let (session, target, pane_id) =
        create_session_with_pane(&handler, "pane-state-kill-session").await;
    let subscription_id = subscribe(&handler, 95, target, false, false).await;

    let response = handler
        .handle(Request::KillSession(KillSessionRequest {
            target: session,
            kill_all_except_target: false,
            clear_alerts: false,
            kill_group: false,
        }))
        .await;
    assert!(matches!(response, Response::KillSession(_)), "{response:?}");

    assert_closed_event(&handler, 95, subscription_id, pane_id).await;
}

#[tokio::test]
async fn kill_window_emits_closed_for_pane_state_subscribers() {
    let handler = RequestHandler::new();
    let (session, _initial_target, _initial_pane_id) =
        create_session_with_pane(&handler, "pane-state-kill-window").await;
    let response = handler
        .handle(Request::NewWindow(Box::new(NewWindowRequest {
            target: session.clone(),
            name: None,
            detached: true,
            environment: None,
            command: None,
            start_directory: None,
            target_window_index: None,
            insert_at_target: false,
            process_command: None,
        })))
        .await;
    assert!(matches!(response, Response::NewWindow(_)), "{response:?}");

    let target = PaneTarget::with_window(session.clone(), 1, 0);
    let pane_id = {
        let state = handler.state.lock().await;
        state
            .sessions
            .session(&session)
            .and_then(|session| session.window_at(1))
            .and_then(|window| window.pane(0))
            .map(|pane| pane.id())
            .expect("second window pane exists")
    };
    let subscription_id = subscribe(&handler, 96, target, false, false).await;

    let response = handler
        .handle(Request::KillWindow(KillWindowRequest {
            target: WindowTarget::with_window(session, 1),
            kill_all_others: false,
        }))
        .await;
    assert!(matches!(response, Response::KillWindow(_)), "{response:?}");

    assert_closed_event(&handler, 96, subscription_id, pane_id).await;
}

#[tokio::test]
async fn pane_kill_ref_emits_closed_for_pane_state_subscribers() {
    let handler = RequestHandler::new();
    let (session, target, pane_id) =
        create_session_with_pane(&handler, "pane-state-pane-kill").await;
    let subscription_id = subscribe(&handler, 97, target, false, false).await;

    let response = handler
        .handle(Request::PaneKill(PaneKillRequest {
            target: PaneTargetRef::by_id(session, pane_id),
            kill_all_except: false,
        }))
        .await;
    assert!(matches!(response, Response::KillPane(_)), "{response:?}");

    assert_closed_event(&handler, 97, subscription_id, pane_id).await;
}

async fn assert_closed_event(
    handler: &RequestHandler,
    connection_id: u64,
    subscription_id: rmux_proto::PaneStateSubscriptionId,
    pane_id: PaneId,
) {
    match read_cursor(handler, connection_id, subscription_id, 0).await {
        Response::PaneStateCursor(response) => {
            assert_eq!(response.events.len(), 1);
            assert!(matches!(
                &response.events[0],
                PaneStateEventDto::Closed {
                    pane_id: event_pane_id,
                    reason: PaneStateClosedReason::Killed,
                    ..
                } if *event_pane_id == pane_id
            ));
        }
        response => panic!("pane-state cursor failed: {response:?}"),
    }
}
