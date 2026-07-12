use rmux_proto::{OptionScopeSelector, RmuxError, SessionId, SessionName, WindowId};

use crate::pane_terminals::{session_not_found, HandlerState};

use super::super::{attach_support::surviving_attached_resize_targets, RequestHandler};

#[derive(Debug, Clone)]
pub(super) enum ResizePolicyReconcileScope {
    AllSessions,
    Session(SessionName),
    ExactWindow {
        session_id: SessionId,
        window_id: WindowId,
    },
}

impl ResizePolicyReconcileScope {
    pub(super) fn capture(
        state: &HandlerState,
        scope: &OptionScopeSelector,
    ) -> Result<Self, RmuxError> {
        match scope {
            OptionScopeSelector::ServerGlobal
            | OptionScopeSelector::SessionGlobal
            | OptionScopeSelector::WindowGlobal => Ok(Self::AllSessions),
            OptionScopeSelector::Session(session_name) => Ok(Self::Session(session_name.clone())),
            OptionScopeSelector::Window(target) => capture_exact_window(
                state,
                target.session_name(),
                target.window_index(),
                target.to_string(),
            ),
            OptionScopeSelector::Pane(target) => capture_exact_window(
                state,
                target.session_name(),
                target.window_index(),
                target.to_string(),
            ),
        }
    }

    pub(super) const fn is_exact_window(&self) -> bool {
        matches!(self, Self::ExactWindow { .. })
    }
}

impl RequestHandler {
    pub(super) async fn reconcile_attached_sizes_for_option_scope(
        &self,
        scope: &ResizePolicyReconcileScope,
    ) -> Vec<SessionName> {
        match scope {
            ResizePolicyReconcileScope::ExactWindow {
                session_id,
                window_id,
            } => {
                let _ = self
                    .reconcile_attached_window_identity_size_and_emit(*session_id, *window_id)
                    .await;
                self.stable_option_resize_refresh_sessions(*session_id, *window_id)
                    .await
            }
            ResizePolicyReconcileScope::AllSessions => {
                let session_names = {
                    let state = self.state.lock().await;
                    state
                        .sessions
                        .iter()
                        .map(|(session_name, _)| session_name.clone())
                        .collect::<Vec<_>>()
                };
                self.reconcile_attached_option_sessions(session_names).await;
                Vec::new()
            }
            ResizePolicyReconcileScope::Session(session_name) => {
                self.reconcile_attached_option_sessions(vec![session_name.clone()])
                    .await;
                Vec::new()
            }
        }
    }

    async fn stable_option_resize_refresh_sessions(
        &self,
        session_id: SessionId,
        window_id: WindowId,
    ) -> Vec<SessionName> {
        let state = self.state.lock().await;
        let identity_survives = state
            .sessions
            .session_by_id(session_id)
            .is_some_and(|session| {
                session
                    .windows()
                    .values()
                    .any(|window| window.id() == window_id)
            });
        if !identity_survives {
            return Vec::new();
        }

        let targets = surviving_attached_resize_targets(&state, [window_id]);
        let mut refresh_sessions = targets
            .iter()
            .flat_map(|target| {
                state
                    .window_linked_session_family_list(target.session_name(), target.window_index())
            })
            .collect::<Vec<_>>();
        refresh_sessions.sort_by(|left, right| left.as_str().cmp(right.as_str()));
        refresh_sessions.dedup();
        refresh_sessions
    }

    async fn reconcile_attached_option_sessions(&self, session_names: Vec<SessionName>) {
        for session_name in session_names {
            if let Ok(Some(target)) = self.reconcile_attached_session_size(&session_name).await {
                self.emit(rmux_core::LifecycleEvent::WindowResized { target })
                    .await;
            }
        }
    }
}

fn capture_exact_window(
    state: &HandlerState,
    session_name: &SessionName,
    window_index: u32,
    target_display: String,
) -> Result<ResizePolicyReconcileScope, RmuxError> {
    let session = state
        .sessions
        .session(session_name)
        .ok_or_else(|| session_not_found(session_name))?;
    let window = session.window_at(window_index).ok_or_else(|| {
        RmuxError::invalid_target(target_display, "window index does not exist in session")
    })?;
    Ok(ResizePolicyReconcileScope::ExactWindow {
        session_id: session.id(),
        window_id: window.id(),
    })
}
