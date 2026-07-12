use std::time::Instant;

use rmux_core::{
    LifecycleEvent, TargetFindContext, TargetFindFlags, TargetFindType, UnresolvedTarget,
};
use rmux_proto::request::{SwitchClientExt2Request, SwitchClientExt3Request};
use rmux_proto::{
    ErrorResponse, OptionName, Response, RmuxError, SessionId, SessionName, SwitchClientResponse,
    Target,
};

use crate::handler_support::attached_client_required;
use crate::pane_io::AttachControl;
use crate::pane_terminals::session_not_found;

#[cfg(feature = "web")]
use super::super::attach_support::attach_render_target_for_session;
use super::super::{
    active_session_target, attach_support::attach_target_for_session, client_environment_snapshot,
    control_support::ManagedClient, parse_session_sort_order, switch_client_target_find_type,
    switch_target_selector_count, update_environment_from_client, with_visible_pane_bases,
    RequestHandler, SessionSortOrder,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SwitchSessionIdentity {
    pub(super) session_name: SessionName,
    pub(super) session_id: SessionId,
}

#[cfg(test)]
#[derive(Debug, Default)]
struct SwitchTargetIdentityPause {
    reached: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[cfg(test)]
static SWITCH_TARGET_IDENTITY_PAUSE: std::sync::Mutex<
    Option<(SessionName, std::sync::Arc<SwitchTargetIdentityPause>)>,
> = std::sync::Mutex::new(None);

#[cfg(test)]
fn install_switch_target_identity_pause(
    session_name: SessionName,
) -> std::sync::Arc<SwitchTargetIdentityPause> {
    let pause = std::sync::Arc::new(SwitchTargetIdentityPause::default());
    *SWITCH_TARGET_IDENTITY_PAUSE
        .lock()
        .expect("switch target identity pause lock") = Some((session_name, pause.clone()));
    pause
}

#[cfg(test)]
async fn pause_after_switch_target_identity_capture(session_name: &SessionName) {
    let pause = SWITCH_TARGET_IDENTITY_PAUSE
        .lock()
        .expect("switch target identity pause lock")
        .as_ref()
        .filter(|(paused_session, _)| paused_session == session_name)
        .map(|(_, pause)| pause.clone());
    let Some(pause) = pause else {
        return;
    };
    pause.reached.notify_one();
    pause.release.notified().await;
    let mut installed = SWITCH_TARGET_IDENTITY_PAUSE
        .lock()
        .expect("switch target identity pause lock");
    if installed.as_ref().is_some_and(|(paused_session, current)| {
        paused_session == session_name && std::sync::Arc::ptr_eq(current, &pause)
    }) {
        *installed = None;
    }
}

impl RequestHandler {
    pub(in crate::handler) async fn handle_switch_client(
        &self,
        requester_pid: u32,
        request: rmux_proto::SwitchClientRequest,
    ) -> Response {
        self.handle_switch_client_ext3(
            requester_pid,
            SwitchClientExt3Request {
                target_client: None,
                target: Some(request.target.to_string()),
                key_table: None,
                last_session: false,
                next_session: false,
                previous_session: false,
                toggle_read_only: false,
                sort_order: None,
                skip_environment_update: false,
                zoom: false,
            },
        )
        .await
    }

    pub(in crate::handler) async fn handle_switch_client_ext(
        &self,
        requester_pid: u32,
        request: rmux_proto::SwitchClientExtRequest,
    ) -> Response {
        self.handle_switch_client_ext3(
            requester_pid,
            SwitchClientExt3Request {
                target_client: None,
                target: request.target.map(|target| target.to_string()),
                key_table: request.key_table,
                last_session: false,
                next_session: false,
                previous_session: false,
                toggle_read_only: false,
                sort_order: None,
                skip_environment_update: false,
                zoom: false,
            },
        )
        .await
    }

    pub(in crate::handler) async fn handle_switch_client_ext2(
        &self,
        requester_pid: u32,
        request: SwitchClientExt2Request,
    ) -> Response {
        self.handle_switch_client_ext3(
            requester_pid,
            SwitchClientExt3Request {
                target_client: None,
                target: request.target.map(|target| target.to_string()),
                key_table: request.key_table,
                last_session: request.last_session,
                next_session: request.next_session,
                previous_session: request.previous_session,
                toggle_read_only: request.toggle_read_only,
                sort_order: request.sort_order,
                skip_environment_update: request.skip_environment_update,
                zoom: false,
            },
        )
        .await
    }

    pub(in crate::handler) async fn handle_switch_client_ext3(
        &self,
        requester_pid: u32,
        request: SwitchClientExt3Request,
    ) -> Response {
        let client = match self
            .resolve_target_managed_client(
                requester_pid,
                request.target_client.as_deref(),
                "switch-client",
            )
            .await
        {
            Ok(client) => client,
            Err(error)
                if request.target_client.is_none()
                    && matches!(
                        &error,
                        RmuxError::Server(message)
                            if message == "switch-client requires an attached client"
                    ) =>
            {
                return Response::Error(ErrorResponse {
                    error: RmuxError::Message("no current client".to_owned()),
                });
            }
            Err(error) => return Response::Error(ErrorResponse { error }),
        };
        if switch_target_selector_count(&request) > 1 {
            return Response::Error(ErrorResponse {
                error: RmuxError::Server(
                    "switch-client accepts only one of -t, -l, -n, or -p".to_owned(),
                ),
            });
        }
        if switch_target_selector_count(&request) == 0
            && request.key_table.is_none()
            && !request.toggle_read_only
        {
            return Response::Error(ErrorResponse {
                error: RmuxError::Server(
                    "switch-client requires -t target, -T key-table, -l, -n, -p, or -r".to_owned(),
                ),
            });
        }

        if let ManagedClient::Attach(attach_pid) = client {
            // tmux clears repeat state and key table for non-repeat invocations. A new
            // -T table is installed below after stale repeat state has been flushed.
            if request.key_table.is_none() {
                let _ = self.set_attached_key_table(attach_pid, None, None).await;
            }
            let mut active_attach = self.active_attach.lock().await;
            if let Some(active) = active_attach.by_pid.get_mut(&attach_pid) {
                active.repeat_active = false;
                active.repeat_deadline = None;
                active.last_key = None;
            }
        }

        let current_session = match self.current_managed_session_identity(client).await {
            Ok(identity) => Some(identity),
            Err(error) if switch_target_selector_count(&request) == 0 => {
                return Response::Error(ErrorResponse { error });
            }
            Err(_) => None,
        };
        let mut session_name = current_session
            .as_ref()
            .map(|identity| identity.session_name.clone());

        let switch_target = if let Some(target) = request.target.as_deref() {
            match self
                .apply_switch_target(
                    target,
                    current_session.as_ref(),
                    TargetFindFlags::NONE,
                    request.zoom,
                )
                .await
            {
                Ok(session_name) => Some(session_name),
                Err(error) => return Response::Error(ErrorResponse { error }),
            }
        } else if request.last_session {
            match client {
                ManagedClient::Attach(attach_pid) => {
                    let active_attach = self.active_attach.lock().await;
                    match active_attach.last_session_identity_for_client(attach_pid) {
                        Ok(Some((session_name, session_id))) => Some(SwitchSessionIdentity {
                            session_name,
                            session_id,
                        }),
                        Ok(None) => None,
                        Err(error) => return Response::Error(ErrorResponse { error }),
                    }
                }
                ManagedClient::Control(control_pid) => self
                    .control_last_session_identity(control_pid)
                    .await
                    .map(|(session_name, session_id)| SwitchSessionIdentity {
                        session_name,
                        session_id,
                    }),
            }
        } else if request.next_session || request.previous_session {
            match self
                .adjacent_session_name(
                    current_session.as_ref(),
                    request.next_session,
                    request.sort_order.as_deref(),
                )
                .await
            {
                Ok(session_name) => session_name,
                Err(error) => return Response::Error(ErrorResponse { error }),
            }
        } else {
            None
        };

        if let Some(target_session) = switch_target {
            #[cfg(test)]
            pause_after_switch_target_identity_capture(&target_session.session_name).await;
            let target_session_name = target_session.session_name.clone();
            let response = self
                .switch_managed_client_to_session_identity(
                    requester_pid,
                    client,
                    target_session,
                    request.skip_environment_update,
                )
                .await;
            let Response::SwitchClient(_) = &response else {
                return response;
            };
            session_name = Some(target_session_name);
        }

        let Some(session_name) = session_name else {
            return Response::Error(ErrorResponse {
                error: attached_client_required("switch-client"),
            });
        };

        if let Some(key_table) = request.key_table {
            let ManagedClient::Attach(attach_pid) = client else {
                return Response::Error(ErrorResponse {
                    error: RmuxError::Server(
                        "switch-client -T is not available for control clients".to_owned(),
                    ),
                });
            };
            if let Err(error) = self
                .apply_attached_key_table(attach_pid, &session_name, key_table)
                .await
            {
                return Response::Error(ErrorResponse { error });
            }
        }

        if request.toggle_read_only {
            let ManagedClient::Attach(attach_pid) = client else {
                return Response::Error(ErrorResponse {
                    error: RmuxError::Server(
                        "switch-client -r is not available for control clients".to_owned(),
                    ),
                });
            };
            let mut active_attach = self.active_attach.lock().await;
            if let Err(error) = active_attach.toggle_read_only(attach_pid) {
                return Response::Error(ErrorResponse { error });
            }
        }

        Response::SwitchClient(SwitchClientResponse { session_name })
    }

    async fn current_managed_session_identity(
        &self,
        client: ManagedClient,
    ) -> Result<SwitchSessionIdentity, RmuxError> {
        match client {
            ManagedClient::Attach(attach_pid) => {
                let state = self.state.lock().await;
                let active_attach = self.active_attach.lock().await;
                let active = active_attach
                    .by_pid
                    .get(&attach_pid)
                    .ok_or_else(|| attached_client_required("switch-client"))?;
                if state
                    .sessions
                    .session(&active.session_name)
                    .is_none_or(|session| session.id() != active.session_id)
                {
                    return Err(session_not_found(&active.session_name));
                }
                Ok(SwitchSessionIdentity {
                    session_name: active.session_name.clone(),
                    session_id: active.session_id,
                })
            }
            ManagedClient::Control(control_pid) => self
                .control_session_identity(control_pid)
                .await
                .map(|(session_name, session_id)| SwitchSessionIdentity {
                    session_name,
                    session_id,
                })
                .ok_or_else(|| attached_client_required("switch-client")),
        }
    }

    pub(super) async fn switch_managed_client_to_session(
        &self,
        requester_pid: u32,
        client: ManagedClient,
        session_name: rmux_proto::SessionName,
        skip_environment_update: bool,
    ) -> Response {
        let target_session = match self.switch_session_identity(session_name).await {
            Ok(identity) => identity,
            Err(error) => return Response::Error(ErrorResponse { error }),
        };
        self.switch_managed_client_to_session_identity(
            requester_pid,
            client,
            target_session,
            skip_environment_update,
        )
        .await
    }

    async fn switch_managed_client_to_session_identity(
        &self,
        requester_pid: u32,
        client: ManagedClient,
        target_session: SwitchSessionIdentity,
        skip_environment_update: bool,
    ) -> Response {
        let SwitchSessionIdentity {
            session_name,
            session_id,
        } = target_session;
        if !skip_environment_update {
            if let Some(client_environment) = client_environment_snapshot(requester_pid) {
                let mut state = self.state.lock().await;
                if state
                    .sessions
                    .session(&session_name)
                    .is_none_or(|session| session.id() != session_id)
                {
                    return Response::Error(ErrorResponse {
                        error: session_not_found(&session_name),
                    });
                }
                update_environment_from_client(&mut state, &session_name, &client_environment);
            }
        }
        let attached_count = self
            .attached_count_after_switch(&session_name, client)
            .await;

        match client {
            ManagedClient::Attach(attach_pid) => {
                let Some((
                    terminal_context,
                    client_size,
                    client_pixels,
                    render_stream,
                    client_flags,
                )) = self
                    .terminal_context_and_size_for_attached_client(attach_pid)
                    .await
                else {
                    return Response::Error(ErrorResponse {
                        error: attached_client_required("switch-client"),
                    });
                };
                if let Err(error) = self
                    .resize_session_geometry_for_attach_client(
                        &session_name,
                        Some(rmux_proto::TerminalGeometry {
                            size: client_size,
                            pixels: client_pixels,
                        }),
                        client_flags,
                        Some(session_id),
                    )
                    .await
                {
                    return Response::Error(ErrorResponse { error });
                }
                let target = {
                    let state = self.state.lock().await;
                    if state
                        .sessions
                        .session(&session_name)
                        .is_none_or(|session| session.id() != session_id)
                    {
                        return Response::Error(ErrorResponse {
                            error: RmuxError::SessionNotFound(session_name.to_string()),
                        });
                    }
                    #[cfg(feature = "web")]
                    let result = if render_stream {
                        attach_render_target_for_session(
                            &state,
                            &session_name,
                            attached_count,
                            &terminal_context,
                            &self.socket_path(),
                        )
                    } else {
                        attach_target_for_session(
                            &state,
                            &session_name,
                            attached_count,
                            &terminal_context,
                            &self.socket_path(),
                        )
                    };
                    #[cfg(not(feature = "web"))]
                    let result = {
                        let _ = render_stream;
                        attach_target_for_session(
                            &state,
                            &session_name,
                            attached_count,
                            &terminal_context,
                            &self.socket_path(),
                        )
                    };
                    match result {
                        Ok(target) => target,
                        Err(error) => return Response::Error(ErrorResponse { error }),
                    }
                };

                match self
                    .send_attach_control_for_session_identity(
                        attach_pid,
                        AttachControl::switch(target),
                        "switch-client",
                        session_name.clone(),
                        session_id,
                    )
                    .await
                {
                    Ok(_previous_session_name) => {
                        let mut state = self.state.lock().await;
                        let Some(session) = state.sessions.session_mut(&session_name) else {
                            return Response::Error(ErrorResponse {
                                error: session_not_found(&session_name),
                            });
                        };
                        if session.id() != session_id {
                            return Response::Error(ErrorResponse {
                                error: session_not_found(&session_name),
                            });
                        }
                        session.touch_attached();
                        drop(state);
                        self.emit(LifecycleEvent::ClientSessionChanged {
                            session_name: session_name.clone(),
                            client_name: Some(attach_pid.to_string()),
                        })
                        .await;
                        Response::SwitchClient(SwitchClientResponse { session_name })
                    }
                    Err(error) => Response::Error(ErrorResponse { error }),
                }
            }
            ManagedClient::Control(control_pid) => {
                {
                    let mut state = self.state.lock().await;
                    let Some(session) = state.sessions.session_mut(&session_name) else {
                        return Response::Error(ErrorResponse {
                            error: RmuxError::SessionNotFound(session_name.to_string()),
                        });
                    };
                    if session.id() != session_id {
                        return Response::Error(ErrorResponse {
                            error: session_not_found(&session_name),
                        });
                    }
                    session.touch_attached();
                }

                match self
                    .set_control_session_identity(control_pid, session_name.clone(), session_id)
                    .await
                {
                    Ok(_previous_session_name) => {
                        self.emit(LifecycleEvent::ClientSessionChanged {
                            session_name: session_name.clone(),
                            client_name: Some(control_pid.to_string()),
                        })
                        .await;
                        Response::SwitchClient(SwitchClientResponse { session_name })
                    }
                    Err(error) => Response::Error(ErrorResponse { error }),
                }
            }
        }
    }

    async fn apply_attached_key_table(
        &self,
        attach_pid: u32,
        session_name: &rmux_proto::SessionName,
        key_table: String,
    ) -> Result<(), RmuxError> {
        let key_table_set_at = Instant::now();
        self.set_attached_key_table(attach_pid, Some(key_table.clone()), Some(key_table_set_at))
            .await?;
        let mut active_attach = self.active_attach.lock().await;
        let Some(active) = active_attach.by_pid.get_mut(&attach_pid) else {
            return Err(attached_client_required("switch-client"));
        };
        active.repeat_active = false;
        active.repeat_deadline = None;
        active.last_key = None;
        drop(active_attach);

        if key_table == "prefix" {
            let prefix_timeout_ms = {
                let state = self.state.lock().await;
                state
                    .options
                    .resolve(Some(session_name), OptionName::PrefixTimeout)
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0)
            };
            if prefix_timeout_ms != 0 {
                self.schedule_attached_prefix_timeout(
                    attach_pid,
                    key_table_set_at,
                    prefix_timeout_ms,
                );
            }
        }

        Ok(())
    }

    pub(super) async fn apply_switch_target(
        &self,
        target: &str,
        current_session: Option<&SwitchSessionIdentity>,
        flags: TargetFindFlags,
        zoom: bool,
    ) -> Result<SwitchSessionIdentity, RmuxError> {
        let find_type = switch_client_target_find_type(target);
        let mut state = self.state.lock().await;
        let current_target = match current_session {
            Some(identity) => {
                if state
                    .sessions
                    .session(&identity.session_name)
                    .is_none_or(|session| session.id() != identity.session_id)
                {
                    return Err(session_not_found(&identity.session_name));
                }
                active_session_target(&state.sessions, &identity.session_name)
            }
            None => None,
        };
        let context = with_visible_pane_bases(
            TargetFindContext::new(current_target),
            &state.sessions,
            &state.options,
        );
        let resolved = state
            .sessions
            .resolve_unresolved_target(
                &UnresolvedTarget::new(target.to_owned()),
                find_type,
                flags,
                &context,
            )
            .map_err(|error| {
                if find_type == TargetFindType::Session {
                    normalize_switch_session_lookup_error(target, error)
                } else {
                    error
                }
            })?;

        if find_type == TargetFindType::Session && !matches!(resolved, Target::Session(_)) {
            return Err(RmuxError::Server(format!(
                "resolve-target produced {} where a session target was required",
                switch_target_response_name(&resolved)
            )));
        }

        let session_name = match resolved {
            Target::Session(session_name) => session_name,
            Target::Window(target) => {
                let session = state
                    .sessions
                    .session_mut(target.session_name())
                    .ok_or_else(|| session_not_found(target.session_name()))?;
                session.select_window(target.window_index())?;
                target.session_name().clone()
            }
            Target::Pane(target) => {
                let session = state
                    .sessions
                    .session_mut(target.session_name())
                    .ok_or_else(|| session_not_found(target.session_name()))?;
                let (was_zoomed, zoom_pane) = {
                    let window = session.window_at(target.window_index()).ok_or_else(|| {
                        RmuxError::invalid_target(
                            target.to_string(),
                            "window index does not exist in session",
                        )
                    })?;
                    (window.is_zoomed(), window.active_pane_index())
                };
                if was_zoomed && zoom {
                    session.toggle_zoom_in_window(target.window_index(), zoom_pane)?;
                }
                session.select_window(target.window_index())?;
                session.select_pane_in_window(target.window_index(), target.pane_index())?;
                if was_zoomed && zoom {
                    session.toggle_zoom_in_window(target.window_index(), target.pane_index())?;
                }
                target.session_name().clone()
            }
        };
        let session_id = state
            .sessions
            .session(&session_name)
            .ok_or_else(|| session_not_found(&session_name))?
            .id();
        Ok(SwitchSessionIdentity {
            session_name,
            session_id,
        })
    }

    async fn adjacent_session_name(
        &self,
        current_session: Option<&SwitchSessionIdentity>,
        forward: bool,
        sort_order: Option<&str>,
    ) -> Result<Option<SwitchSessionIdentity>, RmuxError> {
        let session_names = {
            let state = self.state.lock().await;
            if let Some(identity) = current_session {
                if state
                    .sessions
                    .session(&identity.session_name)
                    .is_none_or(|session| session.id() != identity.session_id)
                {
                    return Err(session_not_found(&identity.session_name));
                }
            }
            let mut sessions = state
                .sessions
                .iter()
                .map(|(session_name, session)| {
                    (
                        session_name.clone(),
                        session.created_at(),
                        session.activity_at(),
                        session.window().size().cols,
                        session.id(),
                    )
                })
                .collect::<Vec<_>>();
            sessions.sort_by(|left, right| {
                let ordering = match parse_session_sort_order(sort_order) {
                    Some(SessionSortOrder::Activity) => left.2.cmp(&right.2),
                    Some(SessionSortOrder::Creation) => left.1.cmp(&right.1),
                    Some(SessionSortOrder::Index) => left.4.cmp(&right.4),
                    Some(SessionSortOrder::Size) => left.3.cmp(&right.3),
                    Some(
                        SessionSortOrder::Name
                        | SessionSortOrder::Modifier
                        | SessionSortOrder::Order,
                    )
                    | None => left.0.as_str().cmp(right.0.as_str()),
                };
                if ordering.is_eq() {
                    left.4.cmp(&right.4)
                } else {
                    ordering
                }
            });
            sessions
                .into_iter()
                .map(
                    |(session_name, _, _, _, session_id)| SwitchSessionIdentity {
                        session_name,
                        session_id,
                    },
                )
                .collect::<Vec<_>>()
        };
        if session_names.is_empty() {
            return Err(RmuxError::Server("no sessions".to_owned()));
        }

        let index = current_session
            .and_then(|current| {
                session_names
                    .iter()
                    .position(|candidate| candidate.session_name == current.session_name)
            })
            .unwrap_or(0);
        let next_index = if forward {
            (index + 1) % session_names.len()
        } else if index == 0 {
            session_names.len().saturating_sub(1)
        } else {
            index - 1
        };
        Ok(session_names.get(next_index).cloned())
    }

    pub(super) async fn switch_session_identity(
        &self,
        session_name: SessionName,
    ) -> Result<SwitchSessionIdentity, RmuxError> {
        let state = self.state.lock().await;
        let session_id = state
            .sessions
            .session(&session_name)
            .ok_or_else(|| session_not_found(&session_name))?
            .id();
        Ok(SwitchSessionIdentity {
            session_name,
            session_id,
        })
    }
}

fn normalize_switch_session_lookup_error(target: &str, error: RmuxError) -> RmuxError {
    if matches!(
        &error,
        RmuxError::InvalidTarget { reason, .. } if reason.starts_with("can't find session: ")
    ) {
        let lookup = target.strip_prefix('=').unwrap_or(target);
        if let Ok(session_name) = SessionName::new(lookup.to_owned()) {
            return session_not_found(&session_name);
        }
    }
    error
}

fn switch_target_response_name(target: &Target) -> &'static str {
    match target {
        Target::Session(_) => "session",
        Target::Window(_) => "window",
        Target::Pane(_) => "pane",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmux_proto::{
        KillSessionRequest, NewSessionRequest, NewWindowRequest, Request, Response, TerminalSize,
    };
    use tokio::sync::mpsc;

    fn session_name(value: &str) -> SessionName {
        SessionName::new(value).expect("valid session name")
    }

    async fn create_session(handler: &RequestHandler, name: SessionName) {
        let response = handler
            .handle(Request::NewSession(NewSessionRequest {
                session_name: name,
                detached: true,
                size: Some(TerminalSize { cols: 80, rows: 24 }),
                environment: None,
            }))
            .await;
        assert!(matches!(response, Response::NewSession(_)), "{response:?}");
    }

    async fn create_window_with_name(
        handler: &RequestHandler,
        session_name: &SessionName,
        window_name: &str,
    ) -> u32 {
        let mut state = handler.state.lock().await;
        let session = state
            .sessions
            .session_mut(session_name)
            .expect("session exists");
        let (window_index, _) = session
            .create_window(TerminalSize { cols: 80, rows: 24 })
            .expect("window create succeeds");
        session
            .rename_window(window_index, window_name.to_owned())
            .expect("window rename succeeds");
        window_index
    }

    #[tokio::test]
    async fn switch_client_fails_closed_when_resolved_session_name_is_recreated() {
        let handler = RequestHandler::new();
        let alpha = session_name("switch-target-identity-alpha");
        let beta = session_name("switch-target-identity-beta");
        create_session(&handler, alpha.clone()).await;
        create_session(&handler, beta.clone()).await;

        let attach_pid = 91_341;
        let (control_tx, mut control_rx) = mpsc::unbounded_channel();
        handler
            .register_attach(attach_pid, alpha.clone(), control_tx)
            .await;
        let original_attach_id = handler
            .active_attach
            .lock()
            .await
            .by_pid
            .get(&attach_pid)
            .expect("attach exists")
            .id;
        let pause = install_switch_target_identity_pause(beta.clone());

        let switch_handler = handler.clone();
        let switch_beta = beta.clone();
        let switch = tokio::spawn(async move {
            switch_handler
                .handle_switch_client_ext3(
                    attach_pid,
                    SwitchClientExt3Request {
                        target_client: None,
                        target: Some(switch_beta.to_string()),
                        key_table: None,
                        last_session: false,
                        next_session: false,
                        previous_session: false,
                        toggle_read_only: false,
                        sort_order: None,
                        skip_environment_update: true,
                        zoom: false,
                    },
                )
                .await
        });

        pause.reached.notified().await;
        let killed = handler
            .handle(Request::KillSession(KillSessionRequest {
                target: beta.clone(),
                kill_all_except_target: false,
                clear_alerts: false,
                kill_group: false,
            }))
            .await;
        assert!(matches!(killed, Response::KillSession(_)), "{killed:?}");
        create_session(&handler, beta.clone()).await;
        pause.release.notify_one();

        assert_eq!(
            switch.await.expect("switch task joins"),
            Response::Error(ErrorResponse {
                error: RmuxError::SessionNotFound(beta.to_string()),
            })
        );
        assert!(matches!(
            control_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        let active_attach = handler.active_attach.lock().await;
        let active = active_attach
            .by_pid
            .get(&attach_pid)
            .expect("original attach survives");
        assert_eq!(active.id, original_attach_id);
        assert_eq!(active.session_name, alpha);
    }

    #[tokio::test]
    async fn switch_client_last_session_keeps_the_captured_session_identity() {
        let handler = RequestHandler::new();
        let alpha = session_name("switch-last-identity-alpha");
        let beta = session_name("switch-last-identity-beta");
        create_session(&handler, alpha.clone()).await;
        create_session(&handler, beta.clone()).await;
        let beta_id = handler
            .state
            .lock()
            .await
            .sessions
            .session(&beta)
            .expect("beta exists")
            .id();

        let attach_pid = 91_342;
        let (control_tx, mut control_rx) = mpsc::unbounded_channel();
        handler
            .register_attach(attach_pid, alpha.clone(), control_tx)
            .await;

        let killed = handler
            .handle(Request::KillSession(KillSessionRequest {
                target: beta.clone(),
                kill_all_except_target: false,
                clear_alerts: false,
                kill_group: false,
            }))
            .await;
        assert!(matches!(killed, Response::KillSession(_)), "{killed:?}");
        create_session(&handler, beta.clone()).await;
        {
            let mut active_attach = handler.active_attach.lock().await;
            let active = active_attach
                .by_pid
                .get_mut(&attach_pid)
                .expect("attach exists");
            active.last_session = Some(beta.clone());
            active.last_session_id = Some(beta_id);
        }

        let response = handler
            .handle_switch_client_ext3(
                attach_pid,
                SwitchClientExt3Request {
                    target_client: None,
                    target: None,
                    key_table: None,
                    last_session: true,
                    next_session: false,
                    previous_session: false,
                    toggle_read_only: false,
                    sort_order: None,
                    skip_environment_update: true,
                    zoom: false,
                },
            )
            .await;

        assert_eq!(
            response,
            Response::Error(ErrorResponse {
                error: RmuxError::SessionNotFound(beta.to_string()),
            })
        );
        assert!(matches!(
            control_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        let active_attach = handler.active_attach.lock().await;
        assert_eq!(
            active_attach
                .by_pid
                .get(&attach_pid)
                .map(|active| active.session_name.clone()),
            Some(alpha)
        );
    }

    #[tokio::test]
    async fn apply_switch_target_resolves_window_id_target() {
        let handler = RequestHandler::new();
        let alpha = session_name("switch-window-id-alpha");
        create_session(&handler, alpha.clone()).await;
        let response = handler
            .handle(Request::NewWindow(Box::new(NewWindowRequest {
                target: alpha.clone(),
                name: None,
                detached: true,
                environment: None,
                command: None,
                start_directory: None,
                target_window_index: None,
                insert_at_target: false,
                process_command: None,
            })))
            .await;
        assert!(matches!(response, Response::NewWindow(_)), "{response:?}");
        let window_id = {
            let state = handler.state.lock().await;
            state
                .sessions
                .session(&alpha)
                .and_then(|session| session.window_at(1))
                .map(|window| window.id().to_string())
                .expect("second window id exists")
        };
        let current = handler
            .switch_session_identity(alpha.clone())
            .await
            .expect("current session identity exists");

        let switched = handler
            .apply_switch_target(&window_id, Some(&current), TargetFindFlags::NONE, false)
            .await
            .expect("window id target resolves");
        assert_eq!(switched.session_name, alpha);
        let state = handler.state.lock().await;
        assert_eq!(
            state
                .sessions
                .session(&alpha)
                .expect("alpha session exists")
                .active_window_index(),
            1
        );
    }

    #[tokio::test]
    async fn apply_switch_target_resolves_bare_session_name_before_window_name() {
        let handler = RequestHandler::new();
        let alpha = session_name("switch-bare-window-alpha");
        let editor = session_name("editor");
        create_session(&handler, alpha.clone()).await;
        create_session(&handler, editor.clone()).await;
        let editor_window = create_window_with_name(&handler, &alpha, "editor").await;
        let current = handler
            .switch_session_identity(alpha.clone())
            .await
            .expect("current session identity exists");

        let switched = handler
            .apply_switch_target("editor", Some(&current), TargetFindFlags::NONE, false)
            .await
            .expect("bare session name resolves before colliding window name");

        assert_eq!(switched.session_name, editor);
        let state = handler.state.lock().await;
        assert_eq!(
            state
                .sessions
                .session(&alpha)
                .expect("alpha session exists")
                .active_window_index(),
            0,
            "colliding alpha window {editor_window} must not be selected"
        );
    }

    #[tokio::test]
    async fn apply_switch_target_rejects_bare_numeric_window_without_session_match() {
        let handler = RequestHandler::new();
        let alpha = session_name("switch-bare-numeric-alpha");
        create_session(&handler, alpha.clone()).await;
        create_window_with_name(&handler, &alpha, "one").await;
        create_window_with_name(&handler, &alpha, "two").await;
        let current = handler
            .switch_session_identity(alpha.clone())
            .await
            .expect("current session identity exists");

        let error = handler
            .apply_switch_target("2", Some(&current), TargetFindFlags::NONE, false)
            .await
            .expect_err("bare numeric window index is not a session target");

        assert!(matches!(error, RmuxError::SessionNotFound(session) if session == "2"));
        let state = handler.state.lock().await;
        assert_eq!(
            state
                .sessions
                .session(&alpha)
                .expect("alpha session exists")
                .active_window_index(),
            0
        );
    }

    #[tokio::test]
    async fn switch_client_dot_target_keeps_current_attached_session() {
        let handler = RequestHandler::new();
        let requester_pid = std::process::id();
        let work = session_name("switch-dot-work");
        let idle = session_name("switch-dot-idle");
        create_session(&handler, work.clone()).await;
        create_session(&handler, idle).await;
        let (control_tx, _control_rx) = mpsc::unbounded_channel();
        handler
            .register_attach(requester_pid, work.clone(), control_tx)
            .await;

        let response = handler
            .handle(Request::SwitchClientExt3(Box::new(
                SwitchClientExt3Request {
                    target_client: None,
                    target: Some(".".to_owned()),
                    key_table: None,
                    last_session: false,
                    next_session: false,
                    previous_session: false,
                    toggle_read_only: false,
                    sort_order: None,
                    skip_environment_update: false,
                    zoom: false,
                },
            )))
            .await;

        assert_eq!(
            response,
            Response::SwitchClient(SwitchClientResponse {
                session_name: work.clone()
            })
        );
        assert_eq!(
            handler
                .attached_session_name_for_command(requester_pid, "switch-client")
                .await
                .expect("attached client remains registered"),
            work
        );
    }
}
