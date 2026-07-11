use std::collections::HashMap;

use rmux_core::{HookStore, LifecycleEvent};
use rmux_proto::{PaneTarget, SessionName};

use super::super::{
    defer_lifecycle_event, prepare_deferred_lifecycle_event, DeferredLifecycleEvent,
    QueuedLifecycleEvent,
};
use crate::pane_terminals::HandlerState;

pub(super) struct KillPaneSessionHookBatch {
    hook_snapshot: HookStore,
    deferred_by_session: HashMap<SessionName, DeferredLifecycleEvent>,
}

impl KillPaneSessionHookBatch {
    pub(super) fn capture(state: &HandlerState, target: &PaneTarget) -> Self {
        let mut candidates =
            state.window_linked_session_family_list(target.session_name(), target.window_index());
        if !candidates.contains(target.session_name()) {
            candidates.push(target.session_name().clone());
        }
        candidates.sort_by(|left, right| left.as_str().cmp(right.as_str()));
        candidates.dedup();

        let deferred_by_session = candidates
            .into_iter()
            .filter_map(|session_name| {
                let session_id = state.sessions.session(&session_name)?.id().as_u32();
                let event = LifecycleEvent::SessionClosed {
                    session_name: session_name.clone(),
                    session_id: Some(session_id),
                };
                Some((session_name, defer_lifecycle_event(state, &event)))
            })
            .collect();

        Self {
            hook_snapshot: state.hooks.clone(),
            deferred_by_session,
        }
    }

    pub(super) fn prepare_destroyed(
        mut self,
        state: &mut HandlerState,
        primary_session: &SessionName,
        destroyed_sessions: &[(SessionName, u32)],
    ) -> Vec<QueuedLifecycleEvent> {
        let mut ordered_sessions = Vec::with_capacity(destroyed_sessions.len());
        if destroyed_sessions
            .iter()
            .any(|(session_name, _)| session_name == primary_session)
        {
            ordered_sessions.push(primary_session.clone());
        }
        ordered_sessions.extend(
            destroyed_sessions
                .iter()
                .map(|(session_name, _)| session_name)
                .filter(|session_name| *session_name != primary_session)
                .cloned(),
        );

        let mut prepared = Vec::with_capacity(ordered_sessions.len());
        for session_name in ordered_sessions {
            let deferred = self.deferred_by_session.remove(&session_name);
            debug_assert!(
                deferred.is_some(),
                "destroyed pane-family session must have a deferred hook snapshot"
            );
            if let Some(deferred) = deferred {
                prepared.push(prepare_deferred_lifecycle_event(
                    state,
                    &mut self.hook_snapshot,
                    deferred,
                ));
            }
            let _ = state.hooks.remove_session(&session_name);
        }
        prepared
    }
}
