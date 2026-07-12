use std::future::Future;

use rmux_proto::{Request, Response, RmuxError, SessionId, SessionName, WindowId, WindowTarget};

use crate::hook_runtime::PendingInlineHook;
use crate::pane_io::HandleOutcome;
use crate::pane_terminals::HandlerState;

use super::RequestHandler;

#[derive(Clone)]
struct ExpectedSessionIdentity {
    name: SessionName,
    id: SessionId,
    window: Option<ExpectedWindowIdentity>,
}

#[derive(Clone, Copy)]
struct ExpectedWindowIdentity {
    index: u32,
    id: WindowId,
}

tokio::task_local! {
    static EXPECTED_SESSION_IDENTITY: ExpectedSessionIdentity;
}

pub(in crate::handler) async fn with_expected_session_identity<T, F>(
    name: SessionName,
    id: SessionId,
    future: F,
) -> T
where
    F: Future<Output = T>,
{
    EXPECTED_SESSION_IDENTITY
        .scope(
            ExpectedSessionIdentity {
                name,
                id,
                window: None,
            },
            future,
        )
        .await
}

pub(in crate::handler) async fn with_expected_window_identity<T, F>(
    name: SessionName,
    session_id: SessionId,
    window_index: u32,
    window_id: WindowId,
    future: F,
) -> T
where
    F: Future<Output = T>,
{
    EXPECTED_SESSION_IDENTITY
        .scope(
            ExpectedSessionIdentity {
                name,
                id: session_id,
                window: Some(ExpectedWindowIdentity {
                    index: window_index,
                    id: window_id,
                }),
            },
            future,
        )
        .await
}

pub(in crate::handler) async fn dispatch_with_expected_session_identity(
    handler: &RequestHandler,
    requester_pid: u32,
    name: SessionName,
    id: SessionId,
    request: Request,
) -> Response {
    let request_for_hooks = request.clone();
    let (outcome, inline_hooks) = with_expected_session_identity(
        name,
        id,
        handler.dispatch_captured(requester_pid, u64::from(requester_pid), request),
    )
    .await;
    finish_identity_dispatch(
        handler,
        requester_pid,
        request_for_hooks,
        outcome,
        inline_hooks,
    )
    .await
}

pub(in crate::handler) async fn dispatch_with_expected_window_identity(
    handler: &RequestHandler,
    requester_pid: u32,
    name: SessionName,
    session_id: SessionId,
    window_index: u32,
    window_id: WindowId,
    request: Request,
) -> Response {
    let request_for_hooks = request.clone();
    let (outcome, inline_hooks) = with_expected_window_identity(
        name,
        session_id,
        window_index,
        window_id,
        handler.dispatch_captured(requester_pid, u64::from(requester_pid), request),
    )
    .await;
    finish_identity_dispatch(
        handler,
        requester_pid,
        request_for_hooks,
        outcome,
        inline_hooks,
    )
    .await
}

async fn finish_identity_dispatch(
    handler: &RequestHandler,
    requester_pid: u32,
    request: Request,
    outcome: HandleOutcome,
    inline_hooks: Vec<PendingInlineHook>,
) -> Response {
    let inline_hook_names = inline_hooks
        .iter()
        .map(|pending| pending.hook)
        .collect::<Vec<_>>();
    handler
        .run_inline_hooks(requester_pid, inline_hooks, None)
        .await;
    handler
        .run_request_hooks(
            requester_pid,
            &request,
            &outcome.response,
            None,
            &inline_hook_names,
        )
        .await;
    outcome.response
}

pub(in crate::handler) fn require_expected_window_identity(
    state: &HandlerState,
    target: &WindowTarget,
) -> Result<(), RmuxError> {
    require_expected_session_identity(state, target.session_name())?;
    let expected = EXPECTED_SESSION_IDENTITY.try_with(Clone::clone).ok();
    let Some(expected_window) = expected.and_then(|expected| expected.window) else {
        return Ok(());
    };
    let matches = expected_window.index == target.window_index()
        && state
            .sessions
            .session(target.session_name())
            .and_then(|session| session.window_at(target.window_index()))
            .is_some_and(|window| window.id() == expected_window.id);
    if matches {
        Ok(())
    } else {
        Err(RmuxError::invalid_target(
            target.to_string(),
            "window identity changed before mutation",
        ))
    }
}

pub(in crate::handler) fn require_expected_session_identity(
    state: &HandlerState,
    session_name: &SessionName,
) -> Result<(), RmuxError> {
    let expected = EXPECTED_SESSION_IDENTITY.try_with(Clone::clone).ok();
    let Some(expected) = expected else {
        return Ok(());
    };
    let matches = expected.name == *session_name
        && state
            .sessions
            .session(session_name)
            .is_some_and(|session| session.id() == expected.id);
    if matches {
        Ok(())
    } else {
        Err(RmuxError::SessionNotFound(session_name.to_string()))
    }
}
