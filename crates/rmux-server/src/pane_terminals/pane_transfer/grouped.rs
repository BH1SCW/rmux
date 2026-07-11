use std::collections::{BTreeSet, HashSet};

use rmux_core::{BreakPaneOptions, PaneId, PaneJoinOptions, PaneSwapOptions, SessionPaneTarget};
use rmux_proto::{
    BreakPaneRequest, BreakPaneResponse, JoinPaneRequest, JoinPaneResponse, PaneTarget, RmuxError,
    SessionName, SwapPaneResponse, WindowTarget,
};

use super::super::{session_not_found, HandlerState};
use super::{join_pane_internal_direction, pane_id_for_target, pane_index_for_id};

impl HandlerState {
    pub(super) fn swap_pane_within_group(
        &mut self,
        source: PaneTarget,
        target: PaneTarget,
        detached: bool,
        preserve_zoom: bool,
    ) -> Result<SwapPaneResponse, RmuxError> {
        let session_name = source.session_name().clone();
        let before_pane_options = self.pane_option_slots_for_session(&session_name)?;
        let session = self
            .sessions
            .session(&session_name)
            .ok_or_else(|| session_not_found(&session_name))?;
        let source_pane_id = pane_id_for_target(session, &source)?;
        let target_pane_id = pane_id_for_target(session, &target)?;
        let source_runtime =
            self.runtime_session_name_for_window(source.session_name(), source.window_index());
        let target_runtime =
            self.runtime_session_name_for_window(target.session_name(), target.window_index());
        self.ensure_window_panes_exist(
            source.session_name(),
            source.window_index(),
            &[source_pane_id],
        )?;
        self.ensure_window_panes_exist(
            target.session_name(),
            target.window_index(),
            &[target_pane_id],
        )?;

        let response = self.mutate_session_transfer_and_resize_terminals(
            &session_name,
            |session| {
                session.swap_panes(
                    SessionPaneTarget::from(&source),
                    SessionPaneTarget::from(&target),
                    PaneSwapOptions::new(detached, preserve_zoom),
                )?;
                Ok(SwapPaneResponse {
                    source: source.clone(),
                    target: target.clone(),
                })
            },
            |state, _| {
                move_grouped_runtime_swap(
                    state,
                    &source_runtime,
                    source_pane_id,
                    &target_runtime,
                    target_pane_id,
                )
            },
            |state, _| {
                rollback_grouped_runtime_swap(
                    state,
                    &source_runtime,
                    source_pane_id,
                    &target_runtime,
                    target_pane_id,
                )
            },
        )?;

        self.synchronize_grouped_transfer_windows(
            &session_name,
            &[source.window_index(), target.window_index()],
        )?;
        self.rekey_and_synchronize_pane_options_after_session_change(
            &before_pane_options,
            &session_name,
        )?;
        Ok(response)
    }

    pub(super) fn join_pane_within_group(
        &mut self,
        request: JoinPaneRequest,
    ) -> Result<JoinPaneResponse, RmuxError> {
        let session_name = request.target.session_name().clone();
        let before_pane_options = self.pane_option_slots_for_session(&session_name)?;
        let session = self
            .sessions
            .session(&session_name)
            .ok_or_else(|| session_not_found(&session_name))?;
        let moved_pane_id = pane_id_for_target(session, &request.source)?;
        let source_runtime = self.runtime_session_name_for_window(
            request.source.session_name(),
            request.source.window_index(),
        );
        let target_runtime = self.runtime_session_name_for_window(
            request.target.session_name(),
            request.target.window_index(),
        );
        self.ensure_window_panes_exist(
            request.source.session_name(),
            request.source.window_index(),
            &[moved_pane_id],
        )?;

        let target = request.target.clone();
        let direction = join_pane_internal_direction(request.direction);
        let response = self.mutate_session_transfer_and_resize_terminals(
            &session_name,
            |session| {
                session.join_pane(
                    SessionPaneTarget::from(&request.source),
                    SessionPaneTarget::from(&request.target),
                    PaneJoinOptions::new(
                        direction,
                        request.detached,
                        request.before,
                        request.full_size,
                        request.size,
                    ),
                )?;
                let moved_index = pane_index_for_id(session, target.window_index(), moved_pane_id)
                    .ok_or_else(|| {
                        RmuxError::Server("moved pane disappeared after join-pane".to_owned())
                    })?;
                Ok(JoinPaneResponse {
                    target: PaneTarget::with_window(
                        session_name.clone(),
                        target.window_index(),
                        moved_index,
                    ),
                })
            },
            |state, _| {
                move_grouped_runtime_pane(state, &source_runtime, &target_runtime, moved_pane_id)
            },
            |state, _| {
                rollback_grouped_runtime_pane(
                    state,
                    &source_runtime,
                    &target_runtime,
                    moved_pane_id,
                )
            },
        )?;

        self.synchronize_grouped_transfer_windows(
            &session_name,
            &[request.source.window_index(), request.target.window_index()],
        )?;
        self.rekey_and_synchronize_pane_options_after_session_change(
            &before_pane_options,
            &session_name,
        )?;
        self.clear_marked_pane_if_id(moved_pane_id);
        Ok(response)
    }

    pub(super) fn break_pane_within_group(
        &mut self,
        request: BreakPaneRequest,
        destination_session_name: SessionName,
    ) -> Result<BreakPaneResponse, RmuxError> {
        let session_name = destination_session_name.clone();
        let before_pane_options = self.pane_option_slots_for_session(&session_name)?;
        let session = self
            .sessions
            .session(&session_name)
            .ok_or_else(|| session_not_found(&session_name))?;
        let moved_pane_id = pane_id_for_target(session, &request.source)?;
        let source_runtime = self.runtime_session_name_for_window(
            request.source.session_name(),
            request.source.window_index(),
        );
        self.ensure_window_panes_exist(
            request.source.session_name(),
            request.source.window_index(),
            &[moved_pane_id],
        )?;

        let response = self.mutate_session_transfer_and_resize_terminals(
            &session_name,
            |session| {
                let destination_index = session.break_pane(
                    SessionPaneTarget::from(&request.source),
                    BreakPaneOptions::new(
                        request.target.as_ref().map(WindowTarget::window_index),
                        request.name.clone(),
                        request.detached,
                        request.after,
                        request.before,
                    ),
                )?;
                Ok(BreakPaneResponse {
                    target: PaneTarget::with_window(
                        destination_session_name.clone(),
                        destination_index,
                        0,
                    ),
                    output: None,
                })
            },
            |state, response| {
                let destination_runtime = state.runtime_session_name_for_window(
                    response.target.session_name(),
                    response.target.window_index(),
                );
                move_grouped_runtime_pane(
                    state,
                    &source_runtime,
                    &destination_runtime,
                    moved_pane_id,
                )
            },
            |state, response| {
                let destination_runtime = state.runtime_session_name_for_window(
                    response.target.session_name(),
                    response.target.window_index(),
                );
                rollback_grouped_runtime_pane(
                    state,
                    &source_runtime,
                    &destination_runtime,
                    moved_pane_id,
                )
            },
        )?;

        self.synchronize_grouped_transfer_windows(
            &session_name,
            &[
                request.source.window_index(),
                response.target.window_index(),
            ],
        )?;
        self.rekey_and_synchronize_pane_options_after_session_change(
            &before_pane_options,
            &session_name,
        )?;
        self.clear_marked_pane_if_id(moved_pane_id);
        Ok(response)
    }

    fn synchronize_grouped_transfer_windows(
        &mut self,
        session_name: &SessionName,
        window_indexes: &[u32],
    ) -> Result<(), RmuxError> {
        let mut affected_sessions = HashSet::new();
        for window_index in window_indexes.iter().copied().collect::<BTreeSet<_>>() {
            if self
                .sessions
                .session(session_name)
                .and_then(|session| session.window_at(window_index))
                .is_none()
            {
                continue;
            }
            affected_sessions.extend(
                self.synchronize_linked_window_family_from_slot(session_name, window_index)?,
            );
        }
        for affected_session in affected_sessions {
            self.sync_pane_lifecycle_dimensions_for_session(&affected_session);
        }
        Ok(())
    }
}

fn move_grouped_runtime_pane(
    state: &mut HandlerState,
    source_runtime: &SessionName,
    destination_runtime: &SessionName,
    pane_id: PaneId,
) -> Result<(), RmuxError> {
    state
        .terminals
        .move_panes_between_sessions(source_runtime, destination_runtime, &[pane_id])?;
    if let Err(error) =
        state.move_pane_outputs_between_sessions(source_runtime, destination_runtime, &[pane_id])
    {
        state.terminals.move_panes_between_sessions(
            destination_runtime,
            source_runtime,
            &[pane_id],
        )?;
        return Err(error);
    }
    Ok(())
}

fn rollback_grouped_runtime_pane(
    state: &mut HandlerState,
    source_runtime: &SessionName,
    destination_runtime: &SessionName,
    pane_id: PaneId,
) -> Result<(), RmuxError> {
    let output_result =
        state.move_pane_outputs_between_sessions(destination_runtime, source_runtime, &[pane_id]);
    let terminal_result = state.terminals.move_panes_between_sessions(
        destination_runtime,
        source_runtime,
        &[pane_id],
    );
    output_result?;
    terminal_result
}

fn move_grouped_runtime_swap(
    state: &mut HandlerState,
    source_runtime: &SessionName,
    source_pane_id: PaneId,
    target_runtime: &SessionName,
    target_pane_id: PaneId,
) -> Result<(), RmuxError> {
    state.terminals.swap_panes_between_sessions(
        source_runtime,
        &[source_pane_id],
        target_runtime,
        &[target_pane_id],
    )?;
    if let Err(error) = state.swap_pane_outputs_between_sessions(
        source_runtime,
        &[source_pane_id],
        target_runtime,
        &[target_pane_id],
    ) {
        state.terminals.swap_panes_between_sessions(
            source_runtime,
            &[target_pane_id],
            target_runtime,
            &[source_pane_id],
        )?;
        return Err(error);
    }
    Ok(())
}

fn rollback_grouped_runtime_swap(
    state: &mut HandlerState,
    source_runtime: &SessionName,
    source_pane_id: PaneId,
    target_runtime: &SessionName,
    target_pane_id: PaneId,
) -> Result<(), RmuxError> {
    let output_result = state.swap_pane_outputs_between_sessions(
        source_runtime,
        &[target_pane_id],
        target_runtime,
        &[source_pane_id],
    );
    let terminal_result = state.terminals.swap_panes_between_sessions(
        source_runtime,
        &[target_pane_id],
        target_runtime,
        &[source_pane_id],
    );
    output_result?;
    terminal_result
}
