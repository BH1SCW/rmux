use super::inactive_winlink_resize::{
    assert_window_and_pty_size, create_sized_session, link_window, register_sized_attach,
    select_window, set_window_size_policy, LARGE_SIZE, SMALL_SIZE,
};
use super::RequestHandler;
use rmux_proto::{
    KillWindowRequest, NewWindowRequest, OptionScopeSelector, Request, Response,
    SetOptionByNameRequest, SetOptionMode, SwapWindowRequest, WindowTarget,
};

async fn create_detached_window(
    handler: &RequestHandler,
    session_name: &rmux_proto::SessionName,
    window_index: u32,
) {
    let response = handler
        .handle(Request::NewWindow(Box::new(NewWindowRequest {
            target: session_name.clone(),
            name: Some(format!("window-{window_index}")),
            detached: true,
            start_directory: None,
            environment: None,
            command: None,
            process_command: None,
            target_window_index: Some(window_index),
            insert_at_target: false,
        })))
        .await;
    assert!(matches!(response, Response::NewWindow(_)), "{response:?}");
}

async fn create_linked_inactive_window_fixture(
    label: &str,
    first_attach_pid: u32,
) -> (
    RequestHandler,
    rmux_proto::SessionName,
    rmux_proto::SessionName,
    tokio::sync::mpsc::UnboundedReceiver<crate::pane_io::AttachControl>,
    tokio::sync::mpsc::UnboundedReceiver<crate::pane_io::AttachControl>,
) {
    let handler = RequestHandler::new();
    let source = create_sized_session(&handler, &format!("{label}-source"), LARGE_SIZE).await;
    let alias = create_sized_session(&handler, &format!("{label}-alias"), LARGE_SIZE).await;
    create_detached_window(&handler, &source, 1).await;
    link_window(
        &handler,
        WindowTarget::with_window(source.clone(), 1),
        WindowTarget::with_window(alias.clone(), 1),
    )
    .await;
    select_window(&handler, WindowTarget::with_window(alias.clone(), 1)).await;
    handler.wait_for_initial_panes_for_test().await;

    let source_rx = register_sized_attach(&handler, first_attach_pid, &source, SMALL_SIZE).await;
    let alias_rx = register_sized_attach(&handler, first_attach_pid + 1, &alias, LARGE_SIZE).await;

    assert_window_and_pty_size(&handler, &source, 0, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &source, 1, LARGE_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, LARGE_SIZE).await;

    (handler, source, alias, source_rx, alias_rx)
}

#[tokio::test]
async fn resize_mutation_kill_window_reconciles_the_new_active_window() {
    let handler = RequestHandler::new();
    let session = create_sized_session(&handler, "resize-kill-active", LARGE_SIZE).await;
    create_detached_window(&handler, &session, 1).await;
    handler.wait_for_initial_panes_for_test().await;
    let _attach_rx = register_sized_attach(&handler, 8_101, &session, SMALL_SIZE).await;

    assert_window_and_pty_size(&handler, &session, 0, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &session, 1, LARGE_SIZE).await;

    let response = handler
        .handle(Request::KillWindow(KillWindowRequest {
            target: WindowTarget::with_window(session.clone(), 0),
            kill_all_others: false,
        }))
        .await;
    assert!(matches!(response, Response::KillWindow(_)), "{response:?}");

    {
        let state = handler.state.lock().await;
        let surviving_session = state.sessions.session(&session).expect("session survives");
        assert_eq!(surviving_session.active_window_index(), 1);
    }
    assert_window_and_pty_size(&handler, &session, 1, SMALL_SIZE).await;
}

#[tokio::test]
async fn resize_mutation_kill_window_reconciles_each_linked_session_new_active_runtime() {
    let handler = RequestHandler::new();
    let source = create_sized_session(&handler, "resize-kill-link-source", LARGE_SIZE).await;
    let alias = create_sized_session(&handler, "resize-kill-link-alias", SMALL_SIZE).await;
    create_detached_window(&handler, &source, 1).await;
    link_window(
        &handler,
        WindowTarget::with_window(source.clone(), 0),
        WindowTarget::with_window(alias.clone(), 1),
    )
    .await;
    select_window(&handler, WindowTarget::with_window(alias.clone(), 1)).await;
    handler.wait_for_initial_panes_for_test().await;

    let _source_rx = register_sized_attach(&handler, 8_151, &source, SMALL_SIZE).await;
    let _alias_rx = register_sized_attach(&handler, 8_152, &alias, LARGE_SIZE).await;
    set_window_size_policy(&handler, &source, 0, "smallest").await;

    assert_window_and_pty_size(&handler, &source, 0, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &source, 1, LARGE_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 0, SMALL_SIZE).await;

    let response = handler
        .handle(Request::KillWindow(KillWindowRequest {
            target: WindowTarget::with_window(source.clone(), 0),
            kill_all_others: false,
        }))
        .await;
    assert!(matches!(response, Response::KillWindow(_)), "{response:?}");

    {
        let state = handler.state.lock().await;
        assert_eq!(
            state
                .sessions
                .session(&source)
                .expect("source survives")
                .active_window_index(),
            1
        );
        let alias_session = state
            .sessions
            .session(&alias)
            .expect("linked session survives");
        assert_eq!(alias_session.active_window_index(), 0);
        assert!(
            alias_session.window_at(1).is_none(),
            "kill-window removes every true link occurrence of the killed window"
        );
    }
    assert_window_and_pty_size(&handler, &source, 1, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 0, LARGE_SIZE).await;
}

#[tokio::test]
async fn resize_mutation_swap_window_reconciles_the_new_active_linked_family() {
    let (handler, source, alias, _source_rx, _alias_rx) =
        create_linked_inactive_window_fixture("resize-swap-active", 8_201).await;

    set_window_size_policy(&handler, &source, 1, "smallest").await;
    let response = handler
        .handle(Request::SetOptionByName(Box::new(SetOptionByNameRequest {
            scope: OptionScopeSelector::Window(WindowTarget::with_window(source.clone(), 1)),
            name: "aggressive-resize".to_owned(),
            value: Some("on".to_owned()),
            mode: SetOptionMode::Replace,
            only_if_unset: false,
            unset: false,
            unset_pane_overrides: false,
            format: false,
            format_target: None,
        })))
        .await;
    assert!(
        matches!(response, Response::SetOptionByName(_)),
        "{response:?}"
    );
    assert_window_and_pty_size(&handler, &source, 1, LARGE_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, LARGE_SIZE).await;

    let response = handler
        .handle(Request::SwapWindow(SwapWindowRequest {
            source: WindowTarget::with_window(source.clone(), 0),
            target: WindowTarget::with_window(source.clone(), 1),
            detached: false,
        }))
        .await;
    assert!(matches!(response, Response::SwapWindow(_)), "{response:?}");

    {
        let state = handler.state.lock().await;
        let source_session = state.sessions.session(&source).expect("source survives");
        let alias_session = state.sessions.session(&alias).expect("alias survives");
        assert_eq!(source_session.active_window_index(), 0);
        assert_eq!(alias_session.active_window_index(), 1);
        assert_eq!(
            source_session
                .window_at(0)
                .expect("source alias exists")
                .id(),
            alias_session
                .window_at(1)
                .expect("linked alias exists")
                .id()
        );
    }
    assert_window_and_pty_size(&handler, &source, 0, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, SMALL_SIZE).await;
}

#[tokio::test]
async fn resize_mutation_window_options_reconcile_the_exact_linked_family() {
    let (handler, source, alias, _source_rx, _alias_rx) =
        create_linked_inactive_window_fixture("resize-option-exact", 8_301).await;

    set_window_size_policy(&handler, &source, 1, "smallest").await;
    assert_window_and_pty_size(&handler, &source, 0, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &source, 1, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, SMALL_SIZE).await;

    let response = handler
        .handle(Request::SetOptionByName(Box::new(SetOptionByNameRequest {
            scope: OptionScopeSelector::Window(WindowTarget::with_window(source.clone(), 1)),
            name: "aggressive-resize".to_owned(),
            value: Some("on".to_owned()),
            mode: SetOptionMode::Replace,
            only_if_unset: false,
            unset: false,
            unset_pane_overrides: false,
            format: false,
            format_target: None,
        })))
        .await;
    assert!(
        matches!(response, Response::SetOptionByName(_)),
        "{response:?}"
    );

    assert_window_and_pty_size(&handler, &source, 0, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &source, 1, LARGE_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, LARGE_SIZE).await;
}
