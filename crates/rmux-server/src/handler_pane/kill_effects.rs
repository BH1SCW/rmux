use std::collections::HashMap;

use rmux_core::{HookStore, LifecycleEvent, WindowId};
use rmux_proto::{PaneTarget, SessionName, WindowTarget};

use super::super::{
    defer_lifecycle_event, prepare_deferred_lifecycle_event, DeferredLifecycleEvent,
    QueuedLifecycleEvent,
};
use crate::pane_terminals::HandlerState;

pub(super) struct KillPaneLifecycleBatch {
    hook_snapshot: HookStore,
    deferred_sessions: HashMap<SessionName, DeferredLifecycleEvent>,
    deferred_windows: Vec<DeferredWindowUnlinked>,
}

struct DeferredWindowUnlinked {
    target: WindowTarget,
    window_id: WindowId,
    event: DeferredLifecycleEvent,
}

impl KillPaneLifecycleBatch {
    pub(super) fn capture(
        state: &HandlerState,
        target: &PaneTarget,
        kill_all_except: bool,
    ) -> Self {
        let mut candidates =
            state.window_linked_session_family_list(target.session_name(), target.window_index());
        if !candidates.contains(target.session_name()) {
            candidates.push(target.session_name().clone());
        }
        candidates.sort_by(|left, right| left.as_str().cmp(right.as_str()));
        candidates.dedup();

        let deferred_sessions = candidates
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

        let deferred_windows = if !kill_all_except
            && state
                .sessions
                .session(target.session_name())
                .and_then(|session| session.window_at(target.window_index()))
                .is_some_and(|window| window.pane_count() == 1)
        {
            let source =
                WindowTarget::with_window(target.session_name().clone(), target.window_index());
            let mut targets =
                state.window_linked_window_targets(target.session_name(), target.window_index());
            if !targets.contains(&source) {
                targets.push(source);
            }
            targets.sort_by(|left, right| {
                left.session_name()
                    .as_str()
                    .cmp(right.session_name().as_str())
                    .then_with(|| left.window_index().cmp(&right.window_index()))
            });
            targets.dedup();
            targets
                .into_iter()
                .filter_map(|window_target| {
                    let window = state
                        .sessions
                        .session(window_target.session_name())?
                        .window_at(window_target.window_index())?;
                    let window_id = window.id();
                    let event = LifecycleEvent::WindowUnlinked {
                        session_name: window_target.session_name().clone(),
                        target: Some(window_target.clone()),
                        window_id: Some(window_id.as_u32()),
                        window_name: Some(window.name().unwrap_or_default().to_owned()),
                    };
                    Some(DeferredWindowUnlinked {
                        target: window_target,
                        window_id,
                        event: defer_lifecycle_event(state, &event),
                    })
                })
                .collect()
        } else {
            Vec::new()
        };

        Self {
            hook_snapshot: state.hooks.clone(),
            deferred_sessions,
            deferred_windows,
        }
    }

    pub(super) fn prepare_committed(
        mut self,
        state: &mut HandlerState,
        destroyed_sessions: &[(SessionName, u32)],
    ) -> Vec<QueuedLifecycleEvent> {
        self.deferred_windows.retain(|window| {
            state
                .sessions
                .session(window.target.session_name())
                .and_then(|session| session.window_at(window.target.window_index()))
                .is_none_or(|current| current.id() != window.window_id)
        });
        let mut ordered_sessions = destroyed_sessions
            .iter()
            .map(|(session_name, _)| session_name.clone())
            .collect::<Vec<_>>();
        ordered_sessions.sort_by(|left, right| left.as_str().cmp(right.as_str()));
        ordered_sessions.dedup();

        let mut prepared = Vec::with_capacity(
            self.deferred_windows
                .len()
                .saturating_add(ordered_sessions.len()),
        );
        let remaining_windows = if self.deferred_windows.is_empty() {
            Vec::new()
        } else {
            let first = self.deferred_windows.remove(0);
            prepared.push(prepare_deferred_lifecycle_event(
                state,
                &mut self.hook_snapshot,
                first.event,
            ));
            self.deferred_windows
        };
        for session_name in ordered_sessions {
            let deferred = self.deferred_sessions.remove(&session_name);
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
        for window in remaining_windows {
            prepared.push(prepare_deferred_lifecycle_event(
                state,
                &mut self.hook_snapshot,
                window.event,
            ));
        }
        prepared
    }
}
