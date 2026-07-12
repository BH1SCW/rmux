//! Stable pane-output alert preparation and deferred dispatch.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rmux_core::{AlertFlags, LifecycleEvent, PaneId, WINDOW_ACTIVITY, WINDOW_BELL};
use rmux_proto::{OptionName, PaneTarget, SessionId, SessionName, WindowId, WindowTarget};

use super::super::{prepare_lifecycle_event, QueuedLifecycleEvent, RequestHandler};
use super::pane_alert_coalescer::PANE_ALERT_COALESCE_DELAY;
use crate::pane_io::{PaneAlertCallback, PaneAlertEvent};
use crate::pane_state_journal::PaneStateChange;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct StableWindowOccurrence {
    window_id: WindowId,
    ordinal: usize,
    occurrence_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct StableWindowAlertIdentity {
    session_id: SessionId,
    window: StableWindowOccurrence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StablePaneAlertIdentity {
    event_runtime_session: SessionName,
    pane_id: PaneId,
    generation: Option<u64>,
    window: StableWindowAlertIdentity,
}

#[derive(Debug)]
pub(in crate::handler) struct PreparedPaneAlertEvent {
    identity: StablePaneAlertIdentity,
    inactive_refresh_sessions: Vec<SessionId>,
    lifecycle_events: Vec<QueuedLifecycleEvent>,
    alert_flags: Option<AlertFlags>,
}

#[derive(Debug, Default)]
struct PendingStableWindowAlert {
    events: Vec<(StablePaneAlertIdentity, AlertFlags)>,
}

impl StableWindowAlertIdentity {
    fn capture(state: &crate::pane_terminals::HandlerState, target: &WindowTarget) -> Option<Self> {
        let session = state.sessions.session(target.session_name())?;
        Some(Self {
            session_id: session.id(),
            window: stable_window_occurrence(session, target.window_index())?,
        })
    }
}

impl StablePaneAlertIdentity {
    fn capture(
        state: &crate::pane_terminals::HandlerState,
        event_runtime_session: SessionName,
        pane_target: &PaneTarget,
        pane_id: PaneId,
        generation: Option<u64>,
    ) -> Option<Self> {
        let window_target = WindowTarget::with_window(
            pane_target.session_name().clone(),
            pane_target.window_index(),
        );
        let session = state.sessions.session(pane_target.session_name())?;
        let window = session.window_at(pane_target.window_index())?;
        (window.pane(pane_target.pane_index())?.id() == pane_id).then_some(Self {
            event_runtime_session,
            pane_id,
            generation,
            window: StableWindowAlertIdentity::capture(state, &window_target)?,
        })
    }

    fn resolve(&self, state: &crate::pane_terminals::HandlerState) -> Option<PaneTarget> {
        let runtime_session = state.resolve_pane_event_runtime_session(
            &self.event_runtime_session,
            self.pane_id,
            self.generation,
        )?;
        let pane_target = state.pane_target_for_runtime_pane(&runtime_session, self.pane_id)?;
        let window_target = WindowTarget::with_window(
            pane_target.session_name().clone(),
            pane_target.window_index(),
        );
        (StableWindowAlertIdentity::capture(state, &window_target)? == self.window)
            .then_some(pane_target)
    }
}

fn stable_window_occurrence(
    session: &rmux_core::Session,
    window_index: u32,
) -> Option<StableWindowOccurrence> {
    let window_id = session.window_at(window_index)?.id();
    let mut ordinal = None;
    let mut occurrence_count = 0;
    for (candidate_index, candidate) in session.windows() {
        if candidate.id() != window_id {
            continue;
        }
        if *candidate_index == window_index {
            ordinal = Some(occurrence_count);
        }
        occurrence_count += 1;
    }
    Some(StableWindowOccurrence {
        window_id,
        ordinal: ordinal?,
        occurrence_count,
    })
}

impl RequestHandler {
    pub(in crate::handler) fn pane_alert_callback(&self) -> PaneAlertCallback {
        let handler = self.downgrade();
        let runtime = tokio::runtime::Handle::current();
        let pending_alerts = Arc::clone(&self.pane_alert_coalescer);
        Arc::new(move |event: PaneAlertEvent| {
            let Some(handler) = handler.upgrade() else {
                return;
            };
            if let Some((old, new)) = event
                .title_change
                .clone()
                .filter(|_| handler.pane_state_has_title_subscriptions())
            {
                handler.record_pane_state_change(
                    event.pane_id,
                    event.generation,
                    PaneStateChange::TitleChanged { old, new },
                );
            }
            let should_spawn = {
                let mut pending_alerts = pending_alerts
                    .lock()
                    .expect("pane alert coalescer mutex must not be poisoned");
                pending_alerts.push(event)
            };
            if !should_spawn {
                return;
            }
            let pending_alerts = Arc::clone(&pending_alerts);
            runtime.spawn(async move {
                tokio::time::sleep(PANE_ALERT_COALESCE_DELAY).await;
                let events = {
                    let mut pending_alerts = pending_alerts
                        .lock()
                        .expect("pane alert coalescer mutex must not be poisoned");
                    pending_alerts.take_pending()
                };
                let inactive_output_refreshes = handler
                    .handle_pane_alert_events_deferred_refresh(events)
                    .await;
                for session_name in inactive_output_refreshes {
                    handler.refresh_attached_session(&session_name).await;
                }
            });
        })
    }

    #[cfg(test)]
    pub(in crate::handler) async fn handle_pane_alert_event(&self, event: PaneAlertEvent) {
        for session_name in self
            .handle_pane_alert_events_deferred_refresh(vec![event])
            .await
        {
            self.refresh_attached_session(&session_name).await;
        }
    }

    async fn handle_pane_alert_events_deferred_refresh(
        &self,
        events: Vec<PaneAlertEvent>,
    ) -> HashSet<SessionName> {
        let mut prepared_events = Vec::new();
        for event in events {
            if let Some(prepared) = self.prepare_pane_alert_event(event).await {
                prepared_events.push(prepared);
            }
        }
        self.apply_prepared_pane_alert_events(prepared_events).await
    }

    pub(in crate::handler) async fn apply_prepared_pane_alert_events(
        &self,
        prepared_events: Vec<PreparedPaneAlertEvent>,
    ) -> HashSet<SessionName> {
        let mut inactive_refresh_session_ids = HashSet::new();
        let mut window_alerts =
            HashMap::<StableWindowAlertIdentity, PendingStableWindowAlert>::new();
        for prepared in prepared_events {
            inactive_refresh_session_ids.extend(prepared.inactive_refresh_sessions);
            for lifecycle_event in prepared.lifecycle_events {
                self.emit_prepared(lifecycle_event).await;
            }
            if let Some(flags) = prepared.alert_flags {
                window_alerts
                    .entry(prepared.identity.window)
                    .or_default()
                    .events
                    .push((prepared.identity, flags));
            }
        }

        self.pause_before_pane_alert_final_apply().await;

        let attached_counts = self.attached_counts_snapshot().await;
        let (plans, automatic_name_refreshes, inactive_output_refreshes) = {
            let mut state = self.state.lock().await;
            let mut plans = Vec::new();
            let mut automatic_name_refreshes = HashSet::new();
            for (window_identity, pending) in window_alerts {
                let mut flags = AlertFlags::empty();
                let mut resolved_target = None;
                let mut representative_identity = None;
                for (pane_identity, event_flags) in pending.events {
                    let Some(pane_target) = pane_identity.resolve(&state) else {
                        continue;
                    };
                    let target = WindowTarget::with_window(
                        pane_target.session_name().clone(),
                        pane_target.window_index(),
                    );
                    if StableWindowAlertIdentity::capture(&state, &target) != Some(window_identity)
                    {
                        continue;
                    }
                    flags = flags.union(event_flags);
                    resolved_target.get_or_insert(target);
                    representative_identity.get_or_insert(pane_identity);
                }
                let Some(mut target) = resolved_target else {
                    continue;
                };

                automatic_name_refreshes.extend(
                    Self::sync_automatic_window_name_for_window_target_locked(
                        &mut state,
                        &target,
                        window_identity.window.window_id,
                    ),
                );

                // Name synchronization may update linked/grouped models. Resolve again before
                // assigning flags or preparing alert hooks.
                let Some(pane_target) = representative_identity
                    .and_then(|identity: StablePaneAlertIdentity| identity.resolve(&state))
                else {
                    continue;
                };
                target = WindowTarget::with_window(
                    pane_target.session_name().clone(),
                    pane_target.window_index(),
                );
                if StableWindowAlertIdentity::capture(&state, &target) != Some(window_identity) {
                    continue;
                }
                let attached_count = attached_counts
                    .get(target.session_name())
                    .copied()
                    .unwrap_or(0);
                plans.extend(self.alerts_queue_window_locked(
                    &mut state,
                    target,
                    flags,
                    attached_count,
                ));
            }
            let inactive_output_refreshes = inactive_refresh_session_ids
                .into_iter()
                .filter_map(|session_id| {
                    state
                        .sessions
                        .session_by_id(session_id)
                        .map(|session| session.name().clone())
                })
                .collect::<HashSet<_>>();
            (plans, automatic_name_refreshes, inactive_output_refreshes)
        };

        for session_name in automatic_name_refreshes {
            self.refresh_attached_session(&session_name).await;
        }
        self.execute_alert_plans(plans).await;
        inactive_output_refreshes
    }

    pub(in crate::handler) async fn prepare_pane_alert_event(
        &self,
        event: PaneAlertEvent,
    ) -> Option<PreparedPaneAlertEvent> {
        let mut state = self.state.lock().await;
        let runtime_session_name = state.resolve_pane_event_runtime_session(
            &event.session_name,
            event.pane_id,
            event.generation,
        )?;
        let pane_target =
            state.pane_target_for_runtime_pane(&runtime_session_name, event.pane_id)?;
        let identity = StablePaneAlertIdentity::capture(
            &state,
            runtime_session_name,
            &pane_target,
            event.pane_id,
            event.generation,
        )?;
        let window_index = pane_target.window_index();
        {
            let session = state.sessions.session_mut(pane_target.session_name())?;
            let window = session.window_at_mut(window_index)?;
            let _ = window.touch_activity_for_pane(pane_target.pane_index());
        }
        let refresh_for_inactive_pane_output = state
            .sessions
            .session(pane_target.session_name())
            .is_some_and(|session| {
                session.active_window_index() != window_index
                    || session.active_pane_id() != Some(event.pane_id)
            });
        let inactive_refresh_sessions = if refresh_for_inactive_pane_output {
            state
                .window_linked_session_family_list(pane_target.session_name(), window_index)
                .into_iter()
                .filter_map(|session_name| {
                    state
                        .sessions
                        .session(&session_name)
                        .map(rmux_core::Session::id)
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut lifecycle_events = Vec::new();
        if event.title_changed {
            lifecycle_events.push(prepare_lifecycle_event(
                &mut state,
                &LifecycleEvent::PaneTitleChanged {
                    target: pane_target.clone(),
                },
            ));
        }
        if event.clipboard_set
            && matches!(
                state.options.resolve(None, OptionName::SetClipboard),
                Some("on")
            )
        {
            lifecycle_events.push(prepare_lifecycle_event(
                &mut state,
                &LifecycleEvent::PaneSetClipboard {
                    target: pane_target,
                },
            ));
        }
        let alert_flags = (event.queue_activity_alert || event.bell_count > 0).then_some(
            if event.bell_count > 0 {
                WINDOW_ACTIVITY.union(WINDOW_BELL)
            } else {
                WINDOW_ACTIVITY
            },
        );

        Some(PreparedPaneAlertEvent {
            identity,
            inactive_refresh_sessions,
            lifecycle_events,
            alert_flags,
        })
    }

    async fn attached_counts_snapshot(&self) -> HashMap<SessionName, usize> {
        let mut counts = HashMap::<SessionName, usize>::new();
        {
            let active_attach = self.active_attach.lock().await;
            for active in active_attach
                .by_pid
                .values()
                .filter(|active| !active.suspended)
            {
                counts
                    .entry(active.session_name.clone())
                    .and_modify(|count| *count = count.saturating_add(1))
                    .or_insert(1);
            }
        }
        {
            let active_control = self.active_control.lock().await;
            for session_name in active_control
                .by_pid
                .values()
                .filter_map(|active| active.session_name.as_ref())
            {
                counts
                    .entry(session_name.clone())
                    .and_modify(|count| *count = count.saturating_add(1))
                    .or_insert(1);
            }
        }
        counts
    }
}
