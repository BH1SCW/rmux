use rmux_core::{HookStore, LifecycleEvent};
use rmux_proto::{
    CommandOutput, ErrorResponse, Response, SessionId, SessionName, Target, WindowTarget,
};

use super::super::{
    defer_lifecycle_event, prepare_deferred_lifecycle_event,
    scripting_support::format_context_for_target, DeferredLifecycleEvent, QueuedLifecycleEvent,
    RequestHandler,
};
use crate::format_runtime::render_runtime_template;
use crate::pane_terminals::HandlerState;

const DEFAULT_BREAK_PANE_FORMAT: &str = "#{session_name}:#{window_index}.#{pane_index}";

struct PaneTransferEffects {
    source_family_sessions: Vec<SessionName>,
    hook_snapshot: HookStore,
    unlinked_windows: Vec<DeferredLifecycleEvent>,
    closed_sessions: Vec<(SessionName, SessionId, DeferredLifecycleEvent)>,
}

struct PreparedPaneTransferEffects {
    source_family_sessions: Vec<SessionName>,
    unlinked_windows: Vec<QueuedLifecycleEvent>,
    closed_sessions: Vec<(SessionName, SessionId, QueuedLifecycleEvent)>,
}

#[derive(Clone, Copy)]
enum SourceWindowEffect {
    None,
    RemoveLinkedFamily,
    MoveGroupedSlots,
}

impl PaneTransferEffects {
    fn capture(
        state: &HandlerState,
        source: &rmux_proto::PaneTarget,
        source_window_effect: SourceWindowEffect,
    ) -> Self {
        let source_family_sessions =
            state.window_linked_session_family_list(source.session_name(), source.window_index());
        let unlinked_windows = unlinked_window_events(state, source, source_window_effect)
            .into_iter()
            .map(|event| defer_lifecycle_event(state, &event))
            .collect();
        let closed_sessions = source_family_sessions
            .iter()
            .filter_map(|session_name| {
                let session_id = state.sessions.session(session_name)?.id().as_u32();
                let event = LifecycleEvent::SessionClosed {
                    session_name: session_name.clone(),
                    session_id: Some(session_id),
                };
                Some((
                    session_name.clone(),
                    SessionId::new(session_id),
                    defer_lifecycle_event(state, &event),
                ))
            })
            .collect();
        Self {
            source_family_sessions,
            hook_snapshot: state.hooks.clone(),
            unlinked_windows,
            closed_sessions,
        }
    }

    fn removed_sessions(&self, state: &HandlerState, response: &Response) -> Vec<SessionName> {
        if !matches!(
            response,
            Response::JoinPane(_) | Response::MovePane(_) | Response::BreakPane(_)
        ) {
            return Vec::new();
        }
        self.source_family_sessions
            .iter()
            .filter(|session_name| state.sessions.session(session_name).is_none())
            .cloned()
            .collect()
    }

    fn prepare_emitted(
        self,
        state: &mut HandlerState,
        removed_sessions: &[SessionName],
    ) -> PreparedPaneTransferEffects {
        let Self {
            source_family_sessions,
            mut hook_snapshot,
            unlinked_windows,
            closed_sessions,
        } = self;
        let unlinked_windows = unlinked_windows
            .into_iter()
            .map(|event| prepare_deferred_lifecycle_event(state, &mut hook_snapshot, event))
            .collect();
        let closed_sessions = closed_sessions
            .into_iter()
            .filter(|(session_name, _, _)| removed_sessions.contains(session_name))
            .map(|(session_name, session_id, event)| {
                (
                    session_name,
                    session_id,
                    prepare_deferred_lifecycle_event(state, &mut hook_snapshot, event),
                )
            })
            .collect();
        PreparedPaneTransferEffects {
            source_family_sessions,
            unlinked_windows,
            closed_sessions,
        }
    }
}

impl RequestHandler {
    pub(in crate::handler) async fn handle_swap_pane(
        &self,
        request: rmux_proto::SwapPaneRequest,
    ) -> Response {
        let source_session_name = request.source.session_name().clone();
        let target_session_name = request.target.session_name().clone();
        let source_window =
            WindowTarget::with_window(source_session_name.clone(), request.source.window_index());
        let target_window =
            WindowTarget::with_window(target_session_name.clone(), request.target.window_index());
        let response = {
            let mut state = self.state.lock().await;
            match state.swap_pane(request) {
                Ok(response) => Response::SwapPane(response),
                Err(error) => Response::Error(ErrorResponse { error }),
            }
        };

        if matches!(response, Response::SwapPane(_)) {
            self.emit(LifecycleEvent::WindowLayoutChanged {
                target: source_window.clone(),
            })
            .await;
            if source_window != target_window {
                self.emit(LifecycleEvent::WindowLayoutChanged {
                    target: target_window,
                })
                .await;
            }
            self.refresh_attached_session(&source_session_name).await;
            if source_session_name != target_session_name {
                self.refresh_attached_session(&target_session_name).await;
            }
        }

        response
    }

    pub(in crate::handler) async fn handle_join_pane(
        &self,
        request: rmux_proto::JoinPaneRequest,
    ) -> Response {
        let source_session_name = request.source.session_name().clone();
        let target_session_name = request.target.session_name().clone();
        let source_window =
            WindowTarget::with_window(source_session_name.clone(), request.source.window_index());
        let target_window =
            WindowTarget::with_window(target_session_name.clone(), request.target.window_index());
        let source_window_effect = if source_window == target_window {
            SourceWindowEffect::None
        } else {
            SourceWindowEffect::RemoveLinkedFamily
        };
        let (response, effects, removed_sessions) = {
            let mut state = self.state.lock().await;
            let effects =
                PaneTransferEffects::capture(&state, &request.source, source_window_effect);
            let response = match state.join_pane(request) {
                Ok(response) => Response::JoinPane(response),
                Err(error) => Response::Error(ErrorResponse { error }),
            };
            let removed_sessions = effects.removed_sessions(&state, &response);
            let effects = matches!(response, Response::JoinPane(_))
                .then(|| effects.prepare_emitted(&mut state, &removed_sessions));
            (response, effects, removed_sessions)
        };

        if let Some(effects) = effects {
            self.begin_pane_transfer_effects(&effects, &removed_sessions, &target_session_name)
                .await;
            self.emit_prepared_unlinked_windows(&effects).await;
            self.emit(LifecycleEvent::WindowLayoutChanged {
                target: source_window.clone(),
            })
            .await;
            if source_window != target_window {
                self.emit(LifecycleEvent::WindowLayoutChanged {
                    target: target_window,
                })
                .await;
            }
            self.finish_pane_transfer_effects(effects, &removed_sessions, &target_session_name)
                .await;
        }

        response
    }

    pub(in crate::handler) async fn handle_move_pane(
        &self,
        request: rmux_proto::MovePaneRequest,
    ) -> Response {
        let source_session_name = request.source.session_name().clone();
        let target_session_name = request.target.session_name().clone();
        let source_window =
            WindowTarget::with_window(source_session_name, request.source.window_index());
        let target_window =
            WindowTarget::with_window(target_session_name.clone(), request.target.window_index());
        let source_window_effect = if source_window == target_window {
            SourceWindowEffect::None
        } else {
            SourceWindowEffect::RemoveLinkedFamily
        };
        let (response, effects, removed_sessions) = {
            let mut state = self.state.lock().await;
            let effects =
                PaneTransferEffects::capture(&state, &request.source, source_window_effect);
            let response = match state.move_pane(request) {
                Ok(response) => Response::MovePane(response),
                Err(error) => Response::Error(ErrorResponse { error }),
            };
            let removed_sessions = effects.removed_sessions(&state, &response);
            let effects = matches!(response, Response::MovePane(_))
                .then(|| effects.prepare_emitted(&mut state, &removed_sessions));
            (response, effects, removed_sessions)
        };

        if let Some(effects) = effects {
            self.begin_pane_transfer_effects(&effects, &removed_sessions, &target_session_name)
                .await;
            self.emit_prepared_unlinked_windows(&effects).await;
            self.emit(LifecycleEvent::WindowLayoutChanged {
                target: source_window.clone(),
            })
            .await;
            if source_window != target_window {
                self.emit(LifecycleEvent::WindowLayoutChanged {
                    target: target_window,
                })
                .await;
            }
            self.finish_pane_transfer_effects(effects, &removed_sessions, &target_session_name)
                .await;
        }

        response
    }

    pub(in crate::handler) async fn handle_break_pane(
        &self,
        request: rmux_proto::BreakPaneRequest,
    ) -> Response {
        let source_session_name = request.source.session_name().clone();
        let source_window =
            WindowTarget::with_window(source_session_name, request.source.window_index());
        let target_session_name = request.target.as_ref().map_or_else(
            || request.source.session_name().clone(),
            |target| target.session_name().clone(),
        );
        let print_target = request.print_target;
        let print_format = request.format.clone();
        let explicit_name = request.name.is_some();
        let (response, effects, removed_sessions) = {
            let mut state = self.state.lock().await;
            let effects = PaneTransferEffects::capture(
                &state,
                &request.source,
                SourceWindowEffect::MoveGroupedSlots,
            );
            let response = match state.break_pane(request) {
                Ok(response) => Response::BreakPane(response),
                Err(error) => Response::Error(ErrorResponse { error }),
            };
            let removed_sessions = effects.removed_sessions(&state, &response);
            let effects = matches!(response, Response::BreakPane(_))
                .then(|| effects.prepare_emitted(&mut state, &removed_sessions));
            (response, effects, removed_sessions)
        };

        if let Some(effects) = effects {
            self.begin_pane_transfer_effects(&effects, &removed_sessions, &target_session_name)
                .await;
            self.emit_prepared_unlinked_windows(&effects).await;
            self.emit(LifecycleEvent::WindowLayoutChanged {
                target: source_window.clone(),
            })
            .await;
            if let Response::BreakPane(success) = &response {
                let target_window = WindowTarget::with_window(
                    success.target.session_name().clone(),
                    success.target.window_index(),
                );
                self.emit(LifecycleEvent::WindowLinked {
                    session_name: target_session_name.clone(),
                    target: Some(target_window.clone()),
                })
                .await;
                if source_window != target_window {
                    self.emit(LifecycleEvent::WindowLayoutChanged {
                        target: target_window,
                    })
                    .await;
                }
            }
            self.finish_pane_transfer_effects(effects, &removed_sessions, &target_session_name)
                .await;
            if !explicit_name {
                if let Response::BreakPane(success) = &response {
                    self.refresh_automatic_window_name_for_pane_target(&success.target)
                        .await;
                }
            }
        }

        if print_target {
            let template = print_format.as_deref().unwrap_or(DEFAULT_BREAK_PANE_FORMAT);
            if let Response::BreakPane(success) = &response {
                let attached_count = self.attached_count(success.target.session_name()).await;
                let output = {
                    let state = self.state.lock().await;
                    let runtime = format_context_for_target(
                        &state,
                        &Target::Pane(success.target.clone()),
                        attached_count,
                    )
                    .map_err(|error| ErrorResponse { error });
                    match runtime {
                        Ok(runtime) => Some(CommandOutput::from_stdout(
                            format!("{}\n", render_runtime_template(template, &runtime, false))
                                .into_bytes(),
                        )),
                        Err(error) => return Response::Error(error),
                    }
                };
                return Response::BreakPane(rmux_proto::BreakPaneResponse {
                    target: success.target.clone(),
                    output,
                });
            }
        }

        response
    }

    async fn begin_pane_transfer_effects(
        &self,
        effects: &PreparedPaneTransferEffects,
        removed_sessions: &[SessionName],
        target_session_name: &SessionName,
    ) {
        for session_name in &effects.source_family_sessions {
            if !removed_sessions.contains(session_name) {
                self.sync_session_silence_timers(session_name).await;
            }
        }
        if !effects.source_family_sessions.contains(target_session_name) {
            self.sync_session_silence_timers(target_session_name).await;
        }
    }

    async fn emit_prepared_unlinked_windows(&self, effects: &PreparedPaneTransferEffects) {
        for event in &effects.unlinked_windows {
            self.emit_prepared(event.clone()).await;
        }
    }

    async fn finish_pane_transfer_effects(
        &self,
        effects: PreparedPaneTransferEffects,
        removed_sessions: &[SessionName],
        target_session_name: &SessionName,
    ) {
        for (session_name, session_id, event) in effects.closed_sessions {
            self.prune_web_session(Some((session_name, session_id)));
            self.emit_prepared(event).await;
        }
        self.remove_session_leases(removed_sessions);
        for session_name in removed_sessions {
            self.exit_attached_session(session_name).await;
            self.cancel_session_silence_timers(session_name).await;
            self.refresh_control_session(session_name).await;
        }
        for session_name in &effects.source_family_sessions {
            if !removed_sessions.contains(session_name) {
                self.refresh_attached_session(session_name).await;
            }
        }
        if !effects.source_family_sessions.contains(target_session_name) {
            self.refresh_attached_session(target_session_name).await;
        }
        if !removed_sessions.is_empty() {
            let _ = self.queue_shutdown_if_server_empty().await;
        }
    }
}

fn unlinked_window_events(
    state: &HandlerState,
    source: &rmux_proto::PaneTarget,
    effect: SourceWindowEffect,
) -> Vec<LifecycleEvent> {
    let source_is_last_pane = state
        .sessions
        .session(source.session_name())
        .and_then(|session| session.window_at(source.window_index()))
        .is_some_and(|window| window.pane_count() == 1);
    if !source_is_last_pane {
        return Vec::new();
    }

    let targets = match effect {
        SourceWindowEffect::None => Vec::new(),
        SourceWindowEffect::RemoveLinkedFamily => {
            state.window_linked_window_targets(source.session_name(), source.window_index())
        }
        SourceWindowEffect::MoveGroupedSlots => state
            .sessions
            .session_group_members(source.session_name())
            .into_iter()
            .map(|session_name| WindowTarget::with_window(session_name, source.window_index()))
            .collect(),
    };
    targets
        .into_iter()
        .filter_map(|target| {
            let window = state
                .sessions
                .session(target.session_name())?
                .window_at(target.window_index())?;
            Some(LifecycleEvent::WindowUnlinked {
                session_name: target.session_name().clone(),
                target: Some(target),
                window_id: Some(window.id().as_u32()),
                window_name: Some(window.name().unwrap_or_default().to_owned()),
            })
        })
        .collect()
}
