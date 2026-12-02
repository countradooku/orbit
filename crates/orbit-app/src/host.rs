//! The background host in the interface (see `docs/HOST.md`).
//!
//! * Notices: the host kept working while Orbit was closed; the engine runs
//!   in this window because the host could not start; a host from another
//!   version of Orbit must restart before this one can connect.
//! * The preference "Keep agents running after closing Orbit", kept in
//!   `<data>/host.json` where the host reads it, and "Start at login", the
//!   host as a login service (`orbit_net::service`).
//! * [`relaunch`]: restart the window (an update, a change of display
//!   server) without stopping the host.
//!
//! The host has no tray or menu-bar icon: GPUI has no status-item API and
//! the host is deliberately headless (no GPUI, a few MB). Work that went on
//! while Orbit was closed is told when the window opens again instead.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::host::HostStatus;
use orbit_proto::*;

use crate::app_state::AppState;

/// Something to tell the user about the background host.
#[derive(Clone, Debug)]
pub enum HostNotice {
    /// The host kept working while Orbit was closed ("2 agents are working").
    KeptWorking(String),
    /// A host from another version of Orbit runs: it must restart before this
    /// window can connect. `status` says what it is doing, when it answered.
    Outdated { version: String, status: Option<HostStatus> },
}

/// Shows `notice` in `window`.
pub fn show(notice: &HostNotice, app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    match notice {
        HostNotice::KeptWorking(summary) => {
            let note = Notification::info(format!("{}.", capitalized(summary)))
                .title("Kept running while Orbit was closed")
                .autohide(true);
            window.push_notification(note, cx);
        }
        HostNotice::Outdated { version, status } => match status.as_ref().and_then(HostStatus::summary) {
            // Nothing would stop: restart it without asking.
            None if status.is_some() => {
                restart_outdated(app, RestartWhen::Now, cx);
                let note = Notification::info(format!("Starting this version’s background host in place of Orbit {version}’s."))
                    .autohide(true);
                window.push_notification(note, cx);
            }
            summary => ask_restart(app, version.clone(), summary, window, cx),
        },
    }
}

/// The engine runs in this window: say why, once.
pub fn show_fallback(reason: &str, window: &mut Window, cx: &mut App) {
    window.push_notification(Notification::warning(reason.to_owned()).title("No background host"), cx);
}

/// A host from another version runs work: restart it now or when it is done.
fn ask_restart(app: &Entity<AppState>, version: String, summary: Option<String>, window: &mut Window, cx: &mut App) {
    let description = match &summary {
        Some(summary) => format!(
            "It runs Orbit {version}, and {summary}. Restarting now stops them; their threads keep what they did so far. \
             This window connects once the host restarts."
        ),
        None => format!("It runs Orbit {version}. This window connects once the host restarts."),
    };
    let app = app.clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (now, later) = (app.clone(), app.clone());
        alert
            .title("Restart the background host?")
            .description(description.clone())
            .footer(
                DialogFooter::new()
                    .child(Button::new("host-restart-now").danger().label("Restart now").on_click(move |_, window, cx| {
                        restart_outdated(&now, RestartWhen::Now, cx);
                        window.close_dialog(cx);
                    }))
                    .child(Button::new("host-restart-later").primary().label("Restart when finished").on_click(
                        move |_, window, cx| {
                            restart_outdated(&later, RestartWhen::WhenIdle, cx);
                            window.close_dialog(cx);
                        },
                    )),
            )
    });
}

fn restart_outdated(app: &Entity<AppState>, when: RestartWhen, cx: &mut App) {
    let Some(host) = app.read(cx).host().cloned() else { return };
    cx.background_spawn(async move {
        if let Err(err) = host.restart_outdated(when) {
            log::warn!("couldn’t restart the background host: {err}");
        }
    })
    .detach();
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

// ── The preference ───────────────────────────────────────────────────────

struct Policy {
    data_dir: PathBuf,
    current: KeepRunning,
    /// The login service, once read (`Err`: why it can't be).
    service: Option<Result<orbit_net::service::ServiceState, String>>,
    /// Installing, removing or reading it.
    service_busy: bool,
}

impl Global for Policy {}

/// Reads the preference from the data folder.
pub fn init(data_dir: &Path, cx: &mut App) {
    let current = orbit_net::host::read_policy(data_dir);
    cx.set_global(Policy { data_dir: data_dir.to_owned(), current, service: None, service_busy: false });
}

pub(crate) fn policy(cx: &App) -> KeepRunning {
    cx.try_global::<Policy>().map(|p| p.current).unwrap_or_default()
}

fn set_policy(value: KeepRunning, cx: &mut App) {
    let Some(policy) = cx.try_global::<Policy>() else { return };
    if policy.current == value {
        return;
    }
    let dir = policy.data_dir.clone();
    cx.global_mut::<Policy>().current = value;
    // The host reads the file whenever it decides; nothing else to tell it.
    cx.background_spawn(async move {
        if let Err(err) = orbit_net::host::write_policy(&dir, value) {
            log::warn!("couldn’t save the background host preference: {err}");
        }
    })
    .detach();
    cx.refresh_windows();
}

/// Settings › General › Background.
pub fn settings_group() -> SettingGroup {
    let items = KeepRunning::ALL.iter().map(|k| (SharedString::from(k.key()), SharedString::from(k.label()))).collect();
    let field = SettingField::dropdown(
        items,
        |cx| SharedString::from(policy(cx).key()),
        |picked: SharedString, cx| {
            if let Some(value) = KeepRunning::from_key(&picked) {
                set_policy(value, cx);
            }
        },
    )
    .default_value(SharedString::from(KeepRunning::default().key()));
    SettingGroup::new().title("Background").items([
        SettingItem::new("Keep agents running after closing Orbit", field)
            .description(
                "While working: agents, commands in terminals and automations due soon carry on after the window \
                 closes, and Orbit’s background host stops a minute after they finish. Terminals are there with their \
                 output when you come back.",
            )
            .keywords(["background", "host", "orbitd", "quit", "close", "daemon"]),
        SettingItem::new("Start at login", SettingField::render(|_, _, cx| service_field(cx)))
            .description(
                "Orbit’s background host starts when you log in and keeps running, before any window opens: \
                 automations fire on time and your other devices reach this computer. Also `orbit service`.",
            )
            .keywords(["service", "systemd", "launchd", "launch agent", "login", "startup", "boot", "daemon"]),
    ])
}

// ── The login service ────────────────────────────────────────────────────

/// Reads, installs or removes the login service off the main thread.
fn service_action(action: Option<bool>, cx: &mut App) {
    let Some(policy) = cx.try_global::<Policy>() else { return };
    if policy.service_busy {
        return;
    }
    let data_dir = policy.data_dir.clone();
    cx.global_mut::<Policy>().service_busy = true;
    let work = cx.background_spawn(async move {
        let (plan, target) = orbit_net::service::here(None, &data_dir)?;
        let runner = orbit_net::service::System;
        match action {
            Some(true) => orbit_net::service::install(&plan, &target, &runner),
            Some(false) => orbit_net::service::uninstall(&plan, &target, &runner),
            None => Ok(orbit_net::service::status(&plan, &target, &runner)),
        }
    });
    cx.spawn(async move |cx| {
        let result = work.await;
        cx.update(|cx| {
            let policy = cx.global_mut::<Policy>();
            policy.service_busy = false;
            policy.service = Some(result);
            cx.refresh_windows();
        });
    })
    .detach();
}

fn service_field(cx: &mut App) -> AnyElement {
    let Some(policy) = cx.try_global::<Policy>() else { return div().into_any_element() };
    let (state, busy) = (policy.service.clone(), policy.service_busy);
    if state.is_none() && !busy {
        service_action(None, cx);
    }
    let theme = cx.theme().clone();
    let (note, on, error) = match &state {
        None => ("Reading…".to_owned(), false, None),
        Some(Err(message)) => (String::new(), false, Some(message.clone())),
        Some(Ok(s)) if !s.installed => (String::new(), false, None),
        Some(Ok(s)) => {
            let running = match s.running {
                Some(true) => ", running",
                Some(false) => ", not running now",
                None => "",
            };
            (format!("As a {}{running}", s.kind), true, None)
        }
    };
    let failed = matches!(&state, Some(Err(_)));
    h_flex()
        .gap_2()
        .when(busy && state.is_some(), |el| el.child(div().text_xs().text_color(theme.muted_foreground).child("Working…")))
        .when(!busy && !note.is_empty(), |el| el.child(div().text_xs().text_color(theme.muted_foreground).child(note)))
        .when_some(error, |el, error| el.child(div().max_w(px(320.)).text_xs().text_color(theme.danger).child(error)))
        .child(
            Switch::new("host-login-service")
                .small()
                .checked(on)
                // Nothing to install (no orbitd beside Orbit, no service manager).
                .disabled(busy || failed)
                .accessibility_label("Start Orbit’s background host at login")
                .on_click(|on: &bool, _, cx| service_action(Some(*on), cx)),
        )
        .into_any_element()
}

// ── Restarting the window ────────────────────────────────────────────────

/// What an update's restart means with the background host: nothing stops.
/// The host is held while the window is replaced, and the new window
/// re-attaches; a new host binary takes over when the old host is idle
/// (or, across a protocol change, when the user says).
struct HostRestart {
    app: Entity<AppState>,
}

impl crate::update::host::RestartHost for HostRestart {
    fn agents_at_risk(&self, _: &App) -> usize {
        0
    }

    fn prepare(&self, cx: &mut App) -> Task<Result<(), String>> {
        crate::settings::flush(cx);
        // Every host this window keeps connected waits for the new window.
        self.app.read(cx).send_all(Command::Host(HostCommand::Hold { ms: RELAUNCH_HOLD_MS }));
        let held = self.app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Hold { ms: RELAUNCH_HOLD_MS }), cx));
        let app = self.app.clone();
        cx.spawn(async move |cx| {
            held.await.map_err(|err| format!("The background host didn’t answer: {err}"))?;
            // Terminals stay running when the window goes.
            app.update(cx, |app, _| app.detach());
            Ok(())
        })
    }
}

/// Makes updates drain into the background host instead of stopping
/// agents, when the engine runs in one.
pub fn install_restart(app: &Entity<AppState>, cx: &mut App) {
    if !app.read(cx).runs_in_process() {
        crate::update::host::set_restart_host(Rc::new(HostRestart { app: app.clone() }), cx);
    }
}

/// How long the host waits for the window to come back after an update or
/// [`relaunch`].
const RELAUNCH_HOLD_MS: u64 = 60_000;

/// Restarts the window (after an update) without stopping the background
/// host: asks the host to wait for the new window, starts `exe` once this
/// process has exited (`--wait-pid`), and quits. Agents, terminals and
/// automations keep running; the new window re-attaches to them.
#[allow(dead_code)] // The updater's entry point (installs land separately).
pub fn relaunch(app: &Entity<AppState>, exe: &Path, cx: &mut App) -> std::io::Result<()> {
    relaunch_with(app, exe, |_| {}, cx)
}

/// [`relaunch`], with `edit` adjusting the new process's command first (its
/// environment, say).
pub fn relaunch_with(
    app: &Entity<AppState>,
    exe: &Path,
    edit: impl FnOnce(&mut std::process::Command),
    cx: &mut App,
) -> std::io::Result<()> {
    app.read(cx).send_all(Command::Host(HostCommand::Hold { ms: RELAUNCH_HOLD_MS }));
    let mut command = std::process::Command::new(exe);
    command.arg("--wait-pid").arg(std::process::id().to_string());
    edit(&mut command);
    command.spawn()?;
    app.update(cx, |app, _| app.detach());
    // Quitting asks first while agents work; a restart already did.
    crate::shell::allow_quit(cx);
    cx.quit();
    Ok(())
}

/// `--wait-pid <pid>` (from [`relaunch`]): waits up to half a minute for
/// the previous window's process to exit, so this one takes its place.
pub fn wait_for_previous(args: &[String]) {
    let Some(pid) = args.iter().position(|a| a == "--wait-pid").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) else {
        return;
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while orbit_net::endpoint::process_alive(pid) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
