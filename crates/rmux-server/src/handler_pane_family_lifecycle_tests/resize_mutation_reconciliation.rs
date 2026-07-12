use super::inactive_winlink_resize::{
    assert_window_and_pty_size, create_sized_session, link_window, register_sized_attach,
    select_window, set_window_size_policy, LARGE_SIZE, SMALL_SIZE,
};
use super::RequestHandler;
use rmux_proto::{
    KillWindowRequest, NewWindowRequest, OptionScopeSelector, RenameSessionRequest, Request,
    Response, SetOptionByNameRequest, SetOptionMode, SwapWindowRequest, WindowTarget,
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

#[tokio::test]
async fn resize_option_reconciliation_follows_a_renamed_session_identity() {
    let (handler, source, alias, _source_rx, _alias_rx) =
        create_linked_inactive_window_fixture("resize-option-rename", 8_351).await;

    set_window_size_policy(&handler, &source, 1, "smallest").await;
    assert_window_and_pty_size(&handler, &source, 1, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, SMALL_SIZE).await;

    let renamed = rmux_proto::SessionName::new("resize-option-rename-renamed")
        .expect("valid renamed session name");
    let state_guard = handler.state.lock().await;
    let mut option_future = Box::pin(handler.handle(Request::SetOptionByName(Box::new(
        SetOptionByNameRequest {
            scope: OptionScopeSelector::Window(WindowTarget::with_window(source.clone(), 1)),
            name: "aggressive-resize".to_owned(),
            value: Some("on".to_owned()),
            mode: SetOptionMode::Replace,
            only_if_unset: false,
            unset: false,
            unset_pane_overrides: false,
            format: false,
            format_target: None,
        },
    ))));
    tokio::select! {
        biased;
        response = &mut option_future => {
            panic!("set-option bypassed the held state lock: {response:?}");
        }
        () = tokio::task::yield_now() => {}
    }

    let mut rename_future =
        Box::pin(handler.handle(Request::RenameSession(RenameSessionRequest {
            target: source.clone(),
            new_name: renamed.clone(),
        })));
    tokio::select! {
        biased;
        response = &mut rename_future => {
            panic!("rename-session bypassed the held state lock: {response:?}");
        }
        () = tokio::task::yield_now() => {}
    }

    drop(state_guard);
    let (option_response, rename_response) = tokio::join!(option_future, rename_future);
    assert!(
        matches!(option_response, Response::SetOptionByName(_)),
        "{option_response:?}"
    );
    assert!(
        matches!(rename_response, Response::RenameSession(_)),
        "{rename_response:?}"
    );

    assert_window_and_pty_size(&handler, &renamed, 1, LARGE_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, LARGE_SIZE).await;
}

#[tokio::test]
async fn resize_option_reconciliation_retries_a_rename_after_stable_selection() {
    let (handler, source, alias, _source_rx, _alias_rx) =
        create_linked_inactive_window_fixture("resize-option-selected-rename", 8_401).await;

    set_window_size_policy(&handler, &source, 1, "smallest").await;
    assert_window_and_pty_size(&handler, &source, 1, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, SMALL_SIZE).await;

    let renamed = rmux_proto::SessionName::new("resize-option-selected-rename-renamed")
        .expect("valid renamed session name");
    let pause = handler.install_attached_size_selection_pause();
    let set_option = handler.handle(Request::SetOptionByName(Box::new(SetOptionByNameRequest {
        scope: OptionScopeSelector::Window(WindowTarget::with_window(source.clone(), 1)),
        name: "aggressive-resize".to_owned(),
        value: Some("on".to_owned()),
        mode: SetOptionMode::Replace,
        only_if_unset: false,
        unset: false,
        unset_pane_overrides: false,
        format: false,
        format_target: None,
    })));
    let rename_after_selection = async {
        pause.reached.notified().await;
        let response = handler
            .handle(Request::RenameSession(RenameSessionRequest {
                target: source.clone(),
                new_name: renamed.clone(),
            }))
            .await;
        pause.release.notify_one();
        response
    };
    let (option_response, rename_response) = tokio::join!(set_option, rename_after_selection);
    assert!(
        matches!(option_response, Response::SetOptionByName(_)),
        "{option_response:?}"
    );
    assert!(
        matches!(rename_response, Response::RenameSession(_)),
        "{rename_response:?}"
    );

    assert_window_and_pty_size(&handler, &renamed, 1, LARGE_SIZE).await;
    assert_window_and_pty_size(&handler, &alias, 1, LARGE_SIZE).await;
}
