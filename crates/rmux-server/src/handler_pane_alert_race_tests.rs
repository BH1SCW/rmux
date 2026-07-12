use super::{QueuedLifecycleEvent, RequestHandler};
use crate::pane_io::{AttachControl, PaneAlertEvent};
use rmux_core::{PaneId, WINDOW_BELL, WINLINK_ACTIVITY, WINLINK_BELL};
use rmux_proto::{
    HookLifecycle, HookName, KillSessionRequest, LinkWindowRequest, NewSessionExtRequest,
    NewWindowRequest, OptionName, OptionScopeSelector, PaneTarget, Request, Response,
    ScopeSelector, SessionName, SetHookMutationRequest, SetOptionByNameRequest, SetOptionMode,
    SetOptionRequest, TerminalSize, WindowId, WindowTarget,
};
use tokio::sync::{broadcast, mpsc};
use tokio::time::{timeout, Duration, Instant};

fn session_name(value: &str) -> SessionName {
    SessionName::new(value).expect("valid session name")
}

#[cfg(unix)]
fn quiet_command() -> Vec<String> {
    ["/bin/sh", "-c", "sleep 60"]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

#[cfg(windows)]
fn quiet_command() -> Vec<String> {
    let system_root =
        std::env::var_os("SystemRoot").unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
    let cmd = std::path::PathBuf::from(system_root)
        .join("System32")
        .join("cmd.exe");
    vec![
        cmd.to_string_lossy().into_owned(),
        "/d".to_owned(),
        "/q".to_owned(),
        "/c".to_owned(),
        "ping -n 120 127.0.0.1 >NUL".to_owned(),
    ]
}

async fn create_quiet_session(handler: &RequestHandler, name: &str) -> SessionName {
    let session = session_name(name);
    let response = handler
        .handle(Request::NewSessionExt(Box::new(NewSessionExtRequest {
            session_name: Some(session.clone()),
            working_directory: None,
            detached: true,
            size: Some(TerminalSize { cols: 80, rows: 24 }),
            environment: None,
            group_target: None,
            attach_if_exists: false,
            detach_other_clients: false,
            kill_other_clients: false,
            flags: None,
            window_name: None,
            print_session_info: false,
            print_format: None,
            command: Some(quiet_command()),
            process_command: None,
            client_environment: None,
            skip_environment_update: false,
        })))
        .await;
    assert!(matches!(response, Response::NewSession(_)), "{response:?}");
    handler
        .wait_for_pane_startup_to_finish_for_test(&PaneTarget::new(session.clone(), 0))
        .await;
    session
}

async fn create_quiet_window(handler: &RequestHandler, session: &SessionName) -> WindowTarget {
    let response = handler
        .handle(Request::NewWindow(Box::new(NewWindowRequest {
            target: session.clone(),
            name: None,
            detached: true,
            start_directory: None,
            environment: None,
            command: Some(quiet_command()),
            process_command: None,
            target_window_index: None,
            insert_at_target: false,
        })))
        .await;
    let Response::NewWindow(response) = response else {
        panic!("expected quiet new-window response, got {response:?}");
    };
    handler
        .wait_for_pane_startup_to_finish_for_test(&PaneTarget::with_window(
            session.clone(),
            response.target.window_index(),
            0,
        ))
        .await;
    response.target
}

async fn set_option(
    handler: &RequestHandler,
    scope: ScopeSelector,
    option: OptionName,
    value: &str,
) {
    let response = handler
        .handle(Request::SetOption(SetOptionRequest {
            scope,
            option,
            value: value.to_owned(),
            mode: SetOptionMode::Replace,
        }))
        .await;
    assert!(matches!(response, Response::SetOption(_)), "{response:?}");
}

async fn enable_clipboard_hooks(handler: &RequestHandler) {
    let response = handler
        .handle(Request::SetOptionByName(Box::new(SetOptionByNameRequest {
            scope: OptionScopeSelector::ServerGlobal,
            name: "set-clipboard".to_owned(),
            value: Some("on".to_owned()),
            mode: SetOptionMode::Replace,
            only_if_unset: false,
            unset: false,
            unset_pane_overrides: false,
            format: false,
            format_target: None,
        })))
        .await;
    assert!(
        matches!(response, Response::SetOptionByName(_)),
        "{response:?}"
    );
}

async fn set_global_hook(handler: &RequestHandler, hook: HookName, command: String) {
    let response = handler
        .handle(Request::SetHookMutation(SetHookMutationRequest {
            scope: ScopeSelector::Global,
            hook,
            command: Some(command),
            lifecycle: HookLifecycle::Persistent,
            append: false,
            unset: false,
            run_immediately: false,
            index: None,
        }))
        .await;
    assert!(matches!(response, Response::SetHook(_)), "{response:?}");
}

async fn pane_identity(
    handler: &RequestHandler,
    target: &WindowTarget,
) -> (PaneId, Option<u64>, WindowId) {
    let state = handler.state.lock().await;
    let window = state
        .sessions
        .session(target.session_name())
        .and_then(|session| session.window_at(target.window_index()))
        .expect("pane-alert target exists");
    let pane_id = window.active_pane().expect("active pane exists").id();
    (
        pane_id,
        Some(state.pane_output_generation(target.session_name(), pane_id)),
        window.id(),
    )
}

fn pane_event(
    session_name: SessionName,
    pane_id: PaneId,
    generation: Option<u64>,
) -> PaneAlertEvent {
    PaneAlertEvent {
        session_name,
        pane_id,
        bell_count: 1,
        title_changed: true,
        title_change: None,
        clipboard_set: true,
        queue_activity_alert: true,
        generation,
    }
}

async fn dispatch_expected_hooks(
    handler: &RequestHandler,
    receiver: &mut broadcast::Receiver<QueuedLifecycleEvent>,
    expected: &[HookName],
) {
    let mut remaining = expected.to_vec();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !remaining.is_empty() {
        let event = timeout(
            deadline.saturating_duration_since(Instant::now()),
            receiver.recv(),
        )
        .await
        .expect("expected lifecycle hook before timeout")
        .expect("lifecycle channel remains open");
        if let Some(position) = remaining.iter().position(|hook| *hook == event.hook_name) {
            remaining.remove(position);
            handler.dispatch_lifecycle_hook(event).await;
        }
    }
}

fn buffer_text(state: &crate::pane_terminals::HandlerState, name: &str) -> Option<String> {
    state
        .buffers
        .show(Some(name))
        .ok()
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
}

async fn drain_controls(receiver: &mut mpsc::UnboundedReceiver<AttachControl>) {
    loop {
        match timeout(Duration::from_millis(20), receiver.recv()).await {
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return,
        }
    }
}

#[tokio::test]
async fn pane_alert_reindex_keeps_hooks_name_and_flags_on_the_original_window_id() {
    let handler = RequestHandler::new();
    let destination = create_quiet_session(&handler, "pane-alert-reindex-destination").await;
    let alerted = create_quiet_window(&handler, &destination).await;
    let source = create_quiet_session(&handler, "pane-alert-reindex-source").await;
    set_option(
        &handler,
        ScopeSelector::Window(alerted.clone()),
        OptionName::MonitorActivity,
        "on",
    )
    .await;
    set_option(
        &handler,
        ScopeSelector::Window(alerted.clone()),
        OptionName::AutomaticRenameFormat,
        "stable-pane-alert-name",
    )
    .await;
    enable_clipboard_hooks(&handler).await;
    let (pane_id, generation, alerted_window_id) = pane_identity(&handler, &alerted).await;
    for (hook, buffer) in [
        (HookName::PaneTitleChanged, "stable-pane-title"),
        (HookName::PaneSetClipboard, "stable-pane-clipboard"),
    ] {
        set_global_hook(
            &handler,
            hook,
            format!(
                "if-shell -F '#{{==:#{{window_id}}:#{{window_index}},{alerted_window_id}:2}}' 'set-buffer -b {buffer} ok' 'set-buffer -b {buffer} bad'"
            ),
        )
        .await;
    }
    let mut lifecycle = handler.subscribe_lifecycle_events();
    let pause = handler.install_pane_alert_apply_pause();
    let task_handler = handler.clone();
    let task_session = destination.clone();
    let mut task = tokio::spawn(async move {
        task_handler
            .handle_pane_alert_event(pane_event(task_session, pane_id, generation))
            .await;
    });
    timeout(Duration::from_secs(3), pause.reached.notified())
        .await
        .expect("pane alert reaches final-apply pause");

    let response = handler
        .handle(Request::LinkWindow(LinkWindowRequest {
            source: WindowTarget::with_window(source, 0),
            target: WindowTarget::with_window(destination.clone(), 0),
            after: true,
            before: false,
            kill_destination: false,
            detached: true,
        }))
        .await;
    assert!(matches!(response, Response::LinkWindow(_)), "{response:?}");
    pause.release.notify_one();
    timeout(Duration::from_secs(5), &mut task)
        .await
        .expect("pane alert finishes after reindex")
        .expect("pane alert task succeeds");

    dispatch_expected_hooks(
        &handler,
        &mut lifecycle,
        &[HookName::PaneTitleChanged, HookName::PaneSetClipboard],
    )
    .await;
    let state = handler.state.lock().await;
    let session = state
        .sessions
        .session(&destination)
        .expect("destination survives");
    let inserted = session.window_at(1).expect("inserted window exists");
    let moved = session.window_at(2).expect("alerted window moved");
    assert_eq!(moved.id(), alerted_window_id);
    assert_ne!(inserted.id(), alerted_window_id);
    assert_eq!(moved.name(), Some("stable-pane-alert-name"));
    assert_ne!(inserted.name(), Some("stable-pane-alert-name"));
    let moved_flags = session.winlink_alert_flags(2);
    assert!(moved_flags.contains(WINLINK_ACTIVITY));
    assert!(moved_flags.contains(WINLINK_BELL));
    assert!(!session
        .winlink_alert_flags(1)
        .intersects(WINLINK_ACTIVITY.union(WINLINK_BELL)));
    assert_eq!(
        buffer_text(&state, "stable-pane-title").as_deref(),
        Some("ok")
    );
    assert_eq!(
        buffer_text(&state, "stable-pane-clipboard").as_deref(),
        Some("ok")
    );
}

#[tokio::test]
async fn pane_alert_replacement_fails_closed_before_hooks_name_or_flags_reach_reused_slot() {
    let handler = RequestHandler::new();
    let destination = create_quiet_session(&handler, "pane-alert-replace-destination").await;
    let alerted = create_quiet_window(&handler, &destination).await;
    let source = create_quiet_session(&handler, "pane-alert-replace-source").await;
    set_option(
        &handler,
        ScopeSelector::Window(alerted.clone()),
        OptionName::MonitorActivity,
        "on",
    )
    .await;
    set_option(
        &handler,
        ScopeSelector::Window(alerted.clone()),
        OptionName::AutomaticRenameFormat,
        "stale-pane-alert-name",
    )
    .await;
    enable_clipboard_hooks(&handler).await;
    let (pane_id, generation, alerted_window_id) = pane_identity(&handler, &alerted).await;
    for (hook, buffer) in [
        (HookName::PaneTitleChanged, "stale-pane-title"),
        (HookName::PaneSetClipboard, "stale-pane-clipboard"),
    ] {
        set_global_hook(
            &handler,
            hook,
            format!("set-buffer -b {buffer} wrong-target"),
        )
        .await;
    }
    let mut lifecycle = handler.subscribe_lifecycle_events();
    let pause = handler.install_pane_alert_apply_pause();
    let task_handler = handler.clone();
    let task_session = destination.clone();
    let mut task = tokio::spawn(async move {
        task_handler
            .handle_pane_alert_event(pane_event(task_session, pane_id, generation))
            .await;
    });
    timeout(Duration::from_secs(3), pause.reached.notified())
        .await
        .expect("pane alert reaches replacement pause");

    let response = handler
        .handle(Request::LinkWindow(LinkWindowRequest {
            source: WindowTarget::with_window(source, 0),
            target: alerted.clone(),
            after: false,
            before: false,
            kill_destination: true,
            detached: true,
        }))
        .await;
    assert!(matches!(response, Response::LinkWindow(_)), "{response:?}");
    pause.release.notify_one();
    timeout(Duration::from_secs(5), &mut task)
        .await
        .expect("pane alert finishes after replacement")
        .expect("pane alert task succeeds");

    dispatch_expected_hooks(
        &handler,
        &mut lifecycle,
        &[HookName::PaneTitleChanged, HookName::PaneSetClipboard],
    )
    .await;
    let state = handler.state.lock().await;
    let session = state
        .sessions
        .session(&destination)
        .expect("destination survives");
    let replacement = session
        .window_at(alerted.window_index())
        .expect("replacement occupies old slot");
    assert_ne!(replacement.id(), alerted_window_id);
    assert_ne!(replacement.name(), Some("stale-pane-alert-name"));
    assert!(!session
        .winlink_alert_flags(alerted.window_index())
        .intersects(WINLINK_ACTIVITY.union(WINLINK_BELL)));
    assert_eq!(buffer_text(&state, "stale-pane-title"), None);
    assert_eq!(buffer_text(&state, "stale-pane-clipboard"), None);
}

#[tokio::test]
async fn alert_plan_effects_follow_session_id_through_hook_rename_and_name_reuse() {
    let handler = RequestHandler::new();
    let alpha = create_quiet_session(&handler, "alert-plan-alpha").await;
    let alerted = create_quiet_window(&handler, &alpha).await;
    let beta = session_name("alert-plan-beta");
    let original_session_id = {
        let state = handler.state.lock().await;
        state.sessions.session(&alpha).expect("alpha exists").id()
    };
    set_option(
        &handler,
        ScopeSelector::Window(alerted.clone()),
        OptionName::MonitorBell,
        "on",
    )
    .await;
    for (option, value) in [
        (OptionName::BellAction, "any"),
        (OptionName::VisualBell, "both"),
    ] {
        set_option(
            &handler,
            ScopeSelector::Session(alpha.clone()),
            option,
            value,
        )
        .await;
    }
    set_global_hook(
        &handler,
        HookName::AlertBell,
        format!("rename-session -t {alpha} {beta}"),
    )
    .await;
    let (beta_tx, mut beta_rx) = mpsc::unbounded_channel();
    handler.register_attach(710, alpha.clone(), beta_tx).await;
    drain_controls(&mut beta_rx).await;
    let mut lifecycle = handler.subscribe_lifecycle_events();
    let pause = handler.install_alert_plan_effect_pause();
    let task_handler = handler.clone();
    let task_target = alerted.clone();
    let mut task = tokio::spawn(async move {
        task_handler
            .alerts_queue_window(task_target, WINDOW_BELL)
            .await;
    });
    timeout(Duration::from_secs(3), pause.reached.notified())
        .await
        .expect("alert plan pauses after hook enqueue");
    dispatch_expected_hooks(&handler, &mut lifecycle, &[HookName::AlertBell]).await;
    {
        let state = handler.state.lock().await;
        assert!(state.sessions.session(&alpha).is_none());
        assert_eq!(
            state
                .sessions
                .session(&beta)
                .expect("hook renamed beta")
                .id(),
            original_session_id
        );
    }

    let reused_alpha = create_quiet_session(&handler, alpha.as_str()).await;
    let (alpha_tx, mut alpha_rx) = mpsc::unbounded_channel();
    handler.register_attach(711, reused_alpha, alpha_tx).await;
    drain_controls(&mut beta_rx).await;
    drain_controls(&mut alpha_rx).await;
    pause.release.notify_one();
    timeout(Duration::from_secs(5), &mut task)
        .await
        .expect("renamed alert plan finishes")
        .expect("alert plan task succeeds");

    let deadline = Instant::now() + Duration::from_secs(3);
    let (mut bell, mut overlay, mut refresh) = (false, false, false);
    while !(bell && overlay && refresh) {
        let control = timeout(
            deadline.saturating_duration_since(Instant::now()),
            beta_rx.recv(),
        )
        .await
        .expect("original session receives all alert effects")
        .expect("original client stays attached");
        match control {
            AttachControl::Write(bytes) if bytes == vec![0x07] => bell = true,
            AttachControl::Overlay(_) => overlay = true,
            AttachControl::Refresh | AttachControl::Switch(_) => refresh = true,
            _ => {}
        }
    }
    assert!(
        timeout(Duration::from_millis(150), alpha_rx.recv())
            .await
            .is_err(),
        "reused alpha incarnation must receive no old alert-plan effect"
    );
}

#[tokio::test]
async fn alert_plan_effects_fail_closed_after_session_destroy_and_name_reuse() {
    let handler = RequestHandler::new();
    let alpha = create_quiet_session(&handler, "alert-plan-destroy-alpha").await;
    let alerted = create_quiet_window(&handler, &alpha).await;
    set_option(
        &handler,
        ScopeSelector::Window(alerted.clone()),
        OptionName::MonitorBell,
        "on",
    )
    .await;
    for (option, value) in [
        (OptionName::BellAction, "any"),
        (OptionName::VisualBell, "both"),
    ] {
        set_option(
            &handler,
            ScopeSelector::Session(alpha.clone()),
            option,
            value,
        )
        .await;
    }
    let pause = handler.install_alert_plan_effect_pause();
    let task_handler = handler.clone();
    let mut task = tokio::spawn(async move {
        task_handler.alerts_queue_window(alerted, WINDOW_BELL).await;
    });
    timeout(Duration::from_secs(3), pause.reached.notified())
        .await
        .expect("alert plan pauses before effects");
    let response = handler
        .handle(Request::KillSession(KillSessionRequest {
            target: alpha.clone(),
            kill_all_except_target: false,
            clear_alerts: false,
            kill_group: false,
        }))
        .await;
    assert!(matches!(response, Response::KillSession(_)), "{response:?}");
    let reused_alpha = create_quiet_session(&handler, alpha.as_str()).await;
    let (control_tx, mut control_rx) = mpsc::unbounded_channel();
    handler.register_attach(712, reused_alpha, control_tx).await;
    drain_controls(&mut control_rx).await;
    pause.release.notify_one();
    timeout(Duration::from_secs(5), &mut task)
        .await
        .expect("destroyed alert plan finishes")
        .expect("alert plan task succeeds");
    assert!(
        timeout(Duration::from_millis(150), control_rx.recv())
            .await
            .is_err(),
        "new alpha incarnation must receive no destroyed-session alert effect"
    );
}
