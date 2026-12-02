//! The shell new terminals start, as Settings › Workspace › Terminal edits
//! it. The host keeps it (`HostCommand::TerminalShell`, its own
//! `terminal.json`), since the program has to exist on the computer that
//! runs the terminals; this global mirrors it for the settings page and
//! saves an edit after a pause, so typing a path costs one round trip.

use std::time::Duration;

use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

const SAVE_DELAY: Duration = Duration::from_millis(700);

pub struct TerminalShell {
    app: Entity<AppState>,
    /// The override as typed; empty is the user's default shell.
    current: String,
    /// The override `ORBIT_TERMINAL_SHELL` imposes on the host, if any.
    from_env: Option<String>,
    /// Why the last edit was refused (the program isn't on the host).
    error: Option<String>,
    save: Option<Task<()>>,
}

impl Global for TerminalShell {}

pub fn init(app: Entity<AppState>, cx: &mut App) {
    cx.set_global(TerminalShell { app, current: String::new(), from_env: None, error: None, save: None });
    reload(cx);
}

/// Reads the host's override (at startup, and when the settings page shows).
pub fn reload(cx: &mut App) {
    let app = cx.global::<TerminalShell>().app.clone();
    let task = app.update(cx, |app, cx| app.call(Command::Host(HostCommand::TerminalShell(None)), cx));
    cx.spawn(async move |cx| {
        if let Ok(Reply::Host(HostReply::TerminalShell { shell, from_env })) = task.await {
            cx.update(|cx| {
                let model = cx.global_mut::<TerminalShell>();
                // An edit made while loading wins.
                if model.save.is_none() {
                    model.current = shell;
                }
                model.from_env = from_env;
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

pub fn current(cx: &App) -> String {
    cx.try_global::<TerminalShell>().map(|m| m.current.clone()).unwrap_or_default()
}

/// What the page says under the field: a refused program, or the
/// environment variable that wins over the setting.
pub fn note(cx: &App) -> Option<(String, bool)> {
    let model = cx.try_global::<TerminalShell>()?;
    if let Some(error) = &model.error {
        return Some((error.clone(), true));
    }
    model.from_env.as_ref().map(|env| (format!("ORBIT_TERMINAL_SHELL is set on this host, so terminals start “{env}”."), false))
}

pub fn set(value: String, cx: &mut App) {
    let model = cx.global_mut::<TerminalShell>();
    if model.current == value {
        return;
    }
    model.current = value;
    let app = model.app.clone();
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DELAY).await;
        let task = cx.update(|cx| {
            let shell = cx.global::<TerminalShell>().current.clone();
            app.update(cx, |app, cx| app.call(Command::Host(HostCommand::TerminalShell(Some(shell))), cx))
        });
        let result = task.await;
        cx.update(|cx| {
            let model = cx.global_mut::<TerminalShell>();
            model.save = None;
            model.error = result.err();
            cx.refresh_windows();
        });
    });
    cx.global_mut::<TerminalShell>().save = Some(task);
    cx.refresh_windows();
}
