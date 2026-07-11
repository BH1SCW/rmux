use super::pane_group_transfer_tests::{
    create_grouped_session, create_session, pane_id, pane_ids, pane_option, set_pane_option,
    split_session,
};
use super::RequestHandler;
use rmux_proto::{
    BreakPaneRequest, JoinPaneRequest, LinkWindowRequest, PaneTarget, Request, Response,
    SplitDirection, SwapPaneRequest, WindowTarget,
};

async fn create_group_with_linked_runtime_window(
    handler: &RequestHandler,
    label: &str,
) -> (
    rmux_proto::SessionName,
    rmux_proto::SessionName,
    rmux_proto::SessionName,
) {
    let owner = create_session(handler, &format!("{label}-owner")).await;
    split_session(handler, &owner).await;
    let linked_owner = create_session(handler, &format!("{label}-linked")).await;
    split_session(handler, &linked_owner).await;

    let response = handler
        .handle(Request::LinkWindow(LinkWindowRequest {
            source: WindowTarget::with_window(linked_owner.clone(), 0),
            target: WindowTarget::with_window(owner.clone(), 1),
            after: false,
            before: false,
            kill_destination: false,
            detached: true,
        }))
        .await;
    assert!(matches!(response, Response::LinkWindow(_)), "{response:?}");

    let peer = create_grouped_session(handler, &format!("{label}-peer"), &owner).await;
    handler.wait_for_initial_panes_for_test().await;
    (owner, peer, linked_owner)
}

#[tokio::test]
async fn swap_between_group_aliases_moves_terminals_across_linked_runtime_owners() {
    let handler = RequestHandler::new();
    let (owner, peer, linked_owner) =
        create_group_with_linked_runtime_window(&handler, "same-group-linked-swap").await;
    let (source_pane_id, target_pane_id) = {
        let state = handler.state.lock().await;
        (pane_id(&state, &owner, 0, 0), pane_id(&state, &peer, 1, 0))
    };
    set_pane_option(
        &handler,
        PaneTarget::with_window(owner.clone(), 0, 0),
        "@same-group-linked-swap",
        "tracked",
    )
    .await;

    let response = handler
        .handle(Request::SwapPane(SwapPaneRequest {
            source: PaneTarget::with_window(owner.clone(), 0, 0),
            target: PaneTarget::with_window(peer.clone(), 1, 0),
            direction: None,
            detached: true,
            preserve_zoom: false,
        }))
        .await;
    assert!(matches!(response, Response::SwapPane(_)), "{response:?}");

    let state = handler.state.lock().await;
    assert_eq!(pane_id(&state, &owner, 0, 0), target_pane_id);
    assert_eq!(pane_id(&state, &peer, 1, 0), source_pane_id);
    assert_eq!(pane_id(&state, &linked_owner, 0, 0), source_pane_id);
    state
        .pane_profile_in_window(&owner, 0, 0)
        .expect("target terminal moved to the group runtime");
    state
        .pane_profile_in_window(&peer, 1, 0)
        .expect("source terminal moved to the linked runtime owner");
    state
        .pane_profile_in_window(&linked_owner, 0, 0)
        .expect("linked slot resolves the moved source terminal");
    drop(state);

    for target in [
        PaneTarget::with_window(peer.clone(), 1, 0),
        PaneTarget::with_window(linked_owner.clone(), 0, 0),
    ] {
        assert_eq!(
            pane_option(&handler, target, "@same-group-linked-swap").await,
            Some("tracked".to_owned()),
        );
    }
    assert_eq!(
        pane_option(
            &handler,
            PaneTarget::with_window(owner, 0, 0),
            "@same-group-linked-swap",
        )
        .await,
        None,
    );
}

#[tokio::test]
async fn join_between_group_aliases_moves_terminal_into_linked_runtime_owner() {
    let handler = RequestHandler::new();
    let (owner, peer, linked_owner) =
        create_group_with_linked_runtime_window(&handler, "same-group-linked-join").await;
    let moved_pane_id = {
        let state = handler.state.lock().await;
        pane_id(&state, &owner, 0, 1)
    };

    let response = handler
        .handle(Request::JoinPane(JoinPaneRequest {
            source: PaneTarget::with_window(owner.clone(), 0, 1),
            target: PaneTarget::with_window(peer.clone(), 1, 0),
            direction: SplitDirection::Vertical,
            detached: true,
            before: false,
            full_size: false,
            size: None,
        }))
        .await;
    let Response::JoinPane(response) = response else {
        panic!("expected linked-runtime join success, got {response:?}");
    };

    let state = handler.state.lock().await;
    assert!(pane_ids(&state, &owner, 0)
        .iter()
        .all(|pane_id| *pane_id != moved_pane_id));
    assert!(pane_ids(&state, &peer, 1).contains(&moved_pane_id));
    assert_eq!(
        pane_ids(&state, &peer, 1),
        pane_ids(&state, &linked_owner, 0)
    );
    state
        .pane_profile_in_window(
            &peer,
            response.target.window_index(),
            response.target.pane_index(),
        )
        .expect("joined pane resolves through the linked runtime owner");
}

#[tokio::test]
async fn break_between_group_aliases_moves_terminal_out_of_linked_runtime_owner() {
    let handler = RequestHandler::new();
    let (owner, peer, linked_owner) =
        create_group_with_linked_runtime_window(&handler, "same-group-linked-break").await;
    let moved_pane_id = {
        let state = handler.state.lock().await;
        pane_id(&state, &peer, 1, 1)
    };

    let response = handler
        .handle(Request::BreakPane(Box::new(BreakPaneRequest {
            source: PaneTarget::with_window(peer.clone(), 1, 1),
            target: Some(WindowTarget::with_window(owner.clone(), 2)),
            name: None,
            detached: true,
            after: false,
            before: false,
            print_target: false,
            format: None,
        })))
        .await;
    assert!(matches!(response, Response::BreakPane(_)), "{response:?}");

    let state = handler.state.lock().await;
    assert_eq!(pane_ids(&state, &owner, 2), vec![moved_pane_id]);
    assert_eq!(
        pane_ids(&state, &owner, 1),
        pane_ids(&state, &linked_owner, 0)
    );
    assert!(!pane_ids(&state, &linked_owner, 0).contains(&moved_pane_id));
    state
        .pane_profile_in_window(&owner, 2, 0)
        .expect("broken pane moved back to the group runtime owner");
}
