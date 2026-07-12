use super::{create_grouped_last_pane_family, RequestHandler};
use crate::pane_io::AttachControl;
use rmux_proto::{
    LinkWindowRequest, OptionName, PaneKillRequest, PaneTargetRef, Request, Response,
    ScopeSelector, SelectWindowRequest, SessionName, SetOptionMode, SetOptionRequest, TerminalSize,
    WindowTarget,
};
use tokio::sync::mpsc;

const LARGE_SIZE: TerminalSize = TerminalSize {
    cols: 132,
    rows: 43,
};
const SMALL_SIZE: TerminalSize = TerminalSize { cols: 72, rows: 19 };

async fn set_smallest_window_size(
    handler: &RequestHandler,
    session_name: &SessionName,
    window_index: u32,
) {
    let response = handler
        .handle(Request::SetOption(SetOptionRequest {
            scope: ScopeSelector::Window(WindowTarget::with_window(
                session_name.clone(),
                window_index,
            )),
            option: OptionName::WindowSize,
            value: "smallest".to_owned(),
            mode: SetOptionMode::Replace,
        }))
        .await;
    assert!(matches!(response, Response::SetOption(_)), "{response:?}");
}

async fn register_sized_attach(
    handler: &RequestHandler,
    attach_pid: u32,
    session_name: &SessionName,
    size: TerminalSize,
) -> mpsc::UnboundedReceiver<AttachControl> {
    let (control_tx, control_rx) = mpsc::unbounded_channel();
    handler
        .register_attach(attach_pid, session_name.clone(), control_tx)
        .await;
    handler
        .handle_attached_resize(attach_pid, size)
        .await
        .expect("attached resize succeeds");
    control_rx
}

async fn assert_window_and_pty_size(
    handler: &RequestHandler,
    session_name: &SessionName,
    window_index: u32,
    expected: TerminalSize,
) {
    let master = {
        let mut state = handler.state.lock().await;
        let window = state
            .sessions
            .session(session_name)
            .and_then(|session| session.window_at(window_index))
            .expect("surviving window exists");
        assert_eq!(window.size(), expected, "surviving model size");
        state
            .clone_pane_master_if_alive(session_name, window_index, 0)
            .expect("surviving pane PTY is alive")
    };
    let pty_size = master.size().expect("surviving pane PTY size is readable");
    let actual_pty_size = TerminalSize {
        cols: pty_size.cols,
        rows: pty_size.rows,
    };
    let expected_with_status_row = TerminalSize {
        cols: expected.cols,
        rows: expected.rows.saturating_sub(1),
    };
    assert!(
        actual_pty_size == expected || actual_pty_size == expected_with_status_row,
        "surviving PTY follows the reconciled window, with at most one status row: {actual_pty_size:?}",
    );
}

async fn assert_attach_removed(handler: &RequestHandler, removed_pid: u32, retained_pid: u32) {
    let active_attach = handler.active_attach.lock().await;
    assert!(!active_attach.by_pid.contains_key(&removed_pid));
    assert!(active_attach.by_pid.contains_key(&retained_pid));
}

#[tokio::test]
async fn pane_id_non_owner_alias_kill_reconciles_smallest_after_small_client_removal() {
    let handler = RequestHandler::new();
    let (_keeper, owner, peer, family_pane_id) =
        create_grouped_last_pane_family(&handler, "pane-id-smallest-non-owner").await;
    set_smallest_window_size(&handler, &owner, 0).await;

    let large_pid = 7301;
    let small_pid = 7302;
    let _large_rx = register_sized_attach(&handler, large_pid, &owner, LARGE_SIZE).await;
    let _small_rx = register_sized_attach(&handler, small_pid, &peer, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &owner, 0, SMALL_SIZE).await;

    let response = handler
        .handle(Request::PaneKill(PaneKillRequest {
            target: PaneTargetRef::by_id(peer.clone(), family_pane_id),
            kill_all_except: false,
        }))
        .await;
    assert!(matches!(response, Response::KillPane(_)), "{response:?}");

    {
        let state = handler.state.lock().await;
        assert!(state.sessions.session(&peer).is_none());
        assert!(state.sessions.session(&owner).is_some());
    }
    assert_attach_removed(&handler, small_pid, large_pid).await;
    assert_window_and_pty_size(&handler, &owner, 0, LARGE_SIZE).await;
}

#[tokio::test]
async fn pane_id_runtime_owner_kill_transfers_and_reconciles_smallest_runtime() {
    let handler = RequestHandler::new();
    let (_keeper, owner, peer, family_pane_id) =
        create_grouped_last_pane_family(&handler, "pane-id-smallest-owner").await;
    set_smallest_window_size(&handler, &owner, 0).await;

    let small_pid = 7311;
    let large_pid = 7312;
    let _small_rx = register_sized_attach(&handler, small_pid, &owner, SMALL_SIZE).await;
    let _large_rx = register_sized_attach(&handler, large_pid, &peer, LARGE_SIZE).await;
    assert_window_and_pty_size(&handler, &owner, 0, SMALL_SIZE).await;

    let response = handler
        .handle(Request::PaneKill(PaneKillRequest {
            target: PaneTargetRef::by_id(owner.clone(), family_pane_id),
            kill_all_except: false,
        }))
        .await;
    assert!(matches!(response, Response::KillPane(_)), "{response:?}");

    {
        let state = handler.state.lock().await;
        assert!(state.sessions.session(&owner).is_none());
        assert!(state.sessions.session(&peer).is_some());
        assert_eq!(state.sessions.runtime_owner(&peer), Some(peer.clone()));
    }
    assert_attach_removed(&handler, small_pid, large_pid).await;
    assert_window_and_pty_size(&handler, &peer, 0, LARGE_SIZE).await;
}

#[tokio::test]
async fn pane_id_group_and_real_winlink_reconcile_smallest_after_alias_removal() {
    let handler = RequestHandler::new();
    let (_keeper, owner, peer, family_pane_id) =
        create_grouped_last_pane_family(&handler, "pane-id-smallest-linked").await;
    let linked_survivor = super::create_session(&handler, "pane-id-smallest-linked-survivor").await;
    let linked = handler
        .handle(Request::LinkWindow(LinkWindowRequest {
            source: WindowTarget::with_window(owner.clone(), 0),
            target: WindowTarget::with_window(linked_survivor.clone(), 1),
            after: false,
            before: false,
            kill_destination: false,
            detached: true,
        }))
        .await;
    assert!(matches!(linked, Response::LinkWindow(_)), "{linked:?}");
    let selected = handler
        .handle(Request::SelectWindow(SelectWindowRequest {
            target: WindowTarget::with_window(linked_survivor.clone(), 1),
        }))
        .await;
    assert!(
        matches!(selected, Response::SelectWindow(_)),
        "{selected:?}"
    );
    handler.wait_for_initial_panes_for_test().await;

    let large_pid = 7321;
    let small_pid = 7322;
    let _large_rx = register_sized_attach(&handler, large_pid, &owner, LARGE_SIZE).await;
    let _small_rx = register_sized_attach(&handler, small_pid, &peer, SMALL_SIZE).await;
    set_smallest_window_size(&handler, &owner, 0).await;
    set_smallest_window_size(&handler, &peer, 0).await;
    set_smallest_window_size(&handler, &linked_survivor, 1).await;
    handler
        .reconcile_attached_session_size_and_emit(&owner)
        .await
        .expect("linked family smallest policy reconciles");
    assert_window_and_pty_size(&handler, &owner, 0, SMALL_SIZE).await;
    assert_window_and_pty_size(&handler, &linked_survivor, 1, SMALL_SIZE).await;

    let response = handler
        .handle(Request::PaneKill(PaneKillRequest {
            target: PaneTargetRef::by_id(peer.clone(), family_pane_id),
            kill_all_except: false,
        }))
        .await;
    assert!(matches!(response, Response::KillPane(_)), "{response:?}");

    {
        let state = handler.state.lock().await;
        assert!(state.sessions.session(&peer).is_none());
        assert!(state.sessions.session(&owner).is_some());
        assert!(state.sessions.session(&linked_survivor).is_some());
    }
    assert_attach_removed(&handler, small_pid, large_pid).await;
    assert_window_and_pty_size(&handler, &owner, 0, LARGE_SIZE).await;
    assert_window_and_pty_size(&handler, &linked_survivor, 1, LARGE_SIZE).await;
}
