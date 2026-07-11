use super::pane_group_transfer_tests::{create_grouped_session, create_session, split_session};
use super::RequestHandler;
use rmux_proto::{
    HookLifecycle, HookName, JoinPaneRequest, PaneTarget, Request, Response, ScopeSelector,
    SetHookRequest, SplitDirection,
};

async fn set_one_shot_hook(
    handler: &RequestHandler,
    scope: ScopeSelector,
    hook: HookName,
    command: &str,
) {
    let response = handler
        .handle(Request::SetHook(SetHookRequest {
            scope,
            hook,
            command: command.to_owned(),
            lifecycle: HookLifecycle::OneShot,
        }))
        .await;
    assert!(matches!(response, Response::SetHook(_)), "{response:?}");
}

fn join_request(source: PaneTarget, target: PaneTarget) -> JoinPaneRequest {
    JoinPaneRequest {
        source,
        target,
        direction: SplitDirection::Vertical,
        detached: true,
        before: false,
        full_size: false,
        size: None,
    }
}

#[tokio::test]
async fn session_closed_one_shot_survives_success_without_session_destruction() {
    let handler = RequestHandler::new();
    let source = create_session(&handler, "one-shot-survives-non-emission-source").await;
    split_session(&handler, &source).await;
    let target = create_session(&handler, "one-shot-survives-non-emission-target").await;
    handler.wait_for_initial_panes_for_test().await;
    set_one_shot_hook(
        &handler,
        ScopeSelector::Session(source.clone()),
        HookName::SessionClosed,
        "display-message -p non-emitted-one-shot",
    )
    .await;
    let mut events = handler.subscribe_lifecycle_events();

    let response = handler
        .handle(Request::JoinPane(join_request(
            PaneTarget::with_window(source.clone(), 0, 1),
            PaneTarget::with_window(target, 0, 0),
        )))
        .await;
    assert!(matches!(response, Response::JoinPane(_)), "{response:?}");

    let state = handler.state.lock().await;
    assert!(state.sessions.session(&source).is_some());
    assert_eq!(
        state
            .hooks
            .session_lifecycle(&source, HookName::SessionClosed),
        Some(HookLifecycle::OneShot)
    );
    drop(state);
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(
                event.event,
                rmux_core::LifecycleEvent::SessionClosed { session_name, .. }
                    if session_name == source
            ),
            "a surviving session must not emit session-closed"
        );
    }
}

#[tokio::test]
async fn session_closed_one_shot_survives_failed_transfer() {
    let handler = RequestHandler::new();
    let source = create_session(&handler, "one-shot-survives-error-source").await;
    let target = create_session(&handler, "one-shot-survives-error-target").await;
    handler.wait_for_initial_panes_for_test().await;
    set_one_shot_hook(
        &handler,
        ScopeSelector::Session(source.clone()),
        HookName::SessionClosed,
        "display-message -p failed-one-shot",
    )
    .await;
    let mut events = handler.subscribe_lifecycle_events();

    let response = handler
        .handle(Request::JoinPane(join_request(
            PaneTarget::with_window(source.clone(), 0, 0),
            PaneTarget::with_window(target, 0, 99),
        )))
        .await;
    assert!(matches!(response, Response::Error(_)), "{response:?}");

    let state = handler.state.lock().await;
    assert!(state.sessions.session(&source).is_some());
    assert_eq!(
        state
            .hooks
            .session_lifecycle(&source, HookName::SessionClosed),
        Some(HookLifecycle::OneShot)
    );
    drop(state);
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(
                event.event,
                rmux_core::LifecycleEvent::SessionClosed { session_name, .. }
                    if session_name == source
            ),
            "a failed transfer must not emit session-closed"
        );
    }
}

#[tokio::test]
async fn session_closed_one_shot_is_emitted_once_for_real_destruction() {
    let handler = RequestHandler::new();
    let source = create_session(&handler, "one-shot-real-destruction-source").await;
    let target = create_session(&handler, "one-shot-real-destruction-target").await;
    handler.wait_for_initial_panes_for_test().await;
    let command = "display-message -p destroyed-one-shot";
    set_one_shot_hook(
        &handler,
        ScopeSelector::Session(source.clone()),
        HookName::SessionClosed,
        command,
    )
    .await;
    let mut events = handler.subscribe_lifecycle_events();

    let response = handler
        .handle(Request::JoinPane(join_request(
            PaneTarget::with_window(source.clone(), 0, 0),
            PaneTarget::with_window(target, 0, 0),
        )))
        .await;
    assert!(matches!(response, Response::JoinPane(_)), "{response:?}");

    assert!(handler
        .state
        .lock()
        .await
        .sessions
        .session(&source)
        .is_none());
    let mut closed_events = 0;
    let mut dispatched_hooks = 0;
    while let Ok(event) = events.try_recv() {
        if matches!(
            event.event,
            rmux_core::LifecycleEvent::SessionClosed { ref session_name, .. }
                if session_name == &source
        ) {
            closed_events += 1;
            dispatched_hooks += event
                .hooks
                .iter()
                .filter(|hook| hook.command() == command)
                .count();
        }
    }
    assert_eq!(closed_events, 1);
    assert_eq!(dispatched_hooks, 1);
}

#[tokio::test]
async fn global_session_closed_one_shot_is_not_duplicated_across_destroyed_group() {
    let handler = RequestHandler::new();
    let owner = create_session(&handler, "global-one-shot-group-owner").await;
    let peer = create_grouped_session(&handler, "global-one-shot-group-peer", &owner).await;
    let target = create_session(&handler, "global-one-shot-group-target").await;
    handler.wait_for_initial_panes_for_test().await;
    let command = "display-message -p global-destroyed-one-shot";
    set_one_shot_hook(
        &handler,
        ScopeSelector::Global,
        HookName::SessionClosed,
        command,
    )
    .await;
    let mut events = handler.subscribe_lifecycle_events();

    let response = handler
        .handle(Request::JoinPane(join_request(
            PaneTarget::with_window(owner.clone(), 0, 0),
            PaneTarget::with_window(target, 0, 0),
        )))
        .await;
    assert!(matches!(response, Response::JoinPane(_)), "{response:?}");

    let state = handler.state.lock().await;
    assert!(state.sessions.session(&owner).is_none());
    assert!(state.sessions.session(&peer).is_none());
    assert_eq!(state.hooks.global_lifecycle(HookName::SessionClosed), None);
    drop(state);
    let mut closed_events = 0;
    let mut dispatched_hooks = 0;
    while let Ok(event) = events.try_recv() {
        if matches!(
            event.event,
            rmux_core::LifecycleEvent::SessionClosed { ref session_name, .. }
                if session_name == &owner || session_name == &peer
        ) {
            closed_events += 1;
            dispatched_hooks += event
                .hooks
                .iter()
                .filter(|hook| hook.command() == command)
                .count();
        }
    }
    assert_eq!(closed_events, 2);
    assert_eq!(dispatched_hooks, 1);
}
