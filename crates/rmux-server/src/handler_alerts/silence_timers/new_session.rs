use rmux_proto::{SessionName, WindowTarget};

use super::{desired_silence_timers, RequestHandler, SilenceTimerState};

impl RequestHandler {
    pub(in crate::handler) async fn sync_new_session_silence_timers(
        &self,
        session_name: &SessionName,
    ) {
        // Serialize with cancel_session_silence_timers: every state-derived
        // timer producer holds the state lock across its timers-map mutation,
        // or a concurrent kill-session can cancel between our state read and
        // our insert and the dead session resurrects an orphan timer.
        let state = self.state.lock().await;
        let (desired, inherited_from) = {
            let Some(session) = state.sessions.session(session_name) else {
                return;
            };
            let targets = session
                .windows()
                .keys()
                .copied()
                .map(|window_index| WindowTarget::with_window(session_name.clone(), window_index))
                .collect::<Vec<_>>();
            let desired = desired_silence_timers(&state, &targets);
            let group_members = state.sessions.session_group_members(session_name);
            let inherited_from = desired
                .iter()
                .map(|desired| {
                    group_members
                        .iter()
                        .filter(|member| *member != session_name)
                        .find_map(|member| {
                            let member_session = state.sessions.session(member)?;
                            let preferred_index = desired.target.window_index();
                            if member_session
                                .window_at(preferred_index)
                                .is_some_and(|window| window.id() == desired.window_id)
                            {
                                return Some(WindowTarget::with_window(
                                    member.clone(),
                                    preferred_index,
                                ));
                            }
                            let mut matches = member_session
                                .windows()
                                .iter()
                                .filter(|(_, window)| window.id() == desired.window_id)
                                .map(|(&index, _)| {
                                    WindowTarget::with_window(member.clone(), index)
                                });
                            let only_match = matches.next()?;
                            matches.next().is_none().then_some(only_match)
                        })
                })
                .collect::<Vec<_>>();
            (desired, inherited_from)
        };

        let mut configure_fresh = Vec::new();
        {
            let mut timers = self
                .silence_timers
                .lock()
                .expect("silence timer mutex must not be poisoned");
            for (desired, source_target) in desired.into_iter().zip(inherited_from) {
                let next_generation = timers
                    .get(&desired.target)
                    .map_or(1, |timer| timer.generation.saturating_add(1));
                if let Some(previous) = timers.remove(&desired.target) {
                    previous.task.abort();
                }
                if desired.seconds == 0 {
                    continue;
                }
                let Some(source_target) = source_target else {
                    configure_fresh.push(desired);
                    continue;
                };
                let inherited_deadline = timers.get(&source_target).and_then(|source| {
                    (source.window_id == desired.window_id).then_some(source.deadline)
                });
                let Some(deadline) = inherited_deadline else {
                    // The matching family timer already expired. A new grouped
                    // alias inherits that expired state and must not rearm it.
                    continue;
                };
                let task = self.spawn_silence_timer_task(
                    desired.target.clone(),
                    desired.session_id,
                    desired.window_id,
                    next_generation,
                    deadline,
                );
                timers.insert(
                    desired.target,
                    SilenceTimerState {
                        session_id: desired.session_id,
                        window_id: desired.window_id,
                        generation: next_generation,
                        deadline,
                        task,
                    },
                );
            }
        }
        for desired in configure_fresh {
            self.configure_silence_timer(desired);
        }
        drop(state);
    }
}
