//! The window's place on screen and, on Linux, the display server it runs on.
//!
//! * **Display server (Linux).** Orbit runs natively on Wayland when the
//!   session has one, and on X11 otherwise. The built-in preview shows
//!   pages with Chrome on either; without Chrome it falls back to WebKitGTK,
//!   which embeds only into X11 windows, so Settings › General › Window
//!   offers X11 (XWayland under a Wayland session) instead. GPUI
//!   cannot change display servers while a window is open, so the choice
//!   applies at the next launch, and changing it offers to restart.
//!   `ORBIT_DISPLAY=x11|wayland` overrides it for one run.
//! * **Window place.** The size, position and maximised or full-screen
//!   state are remembered (`ShellPrefs::window`) and restored at launch.
//!   Wayland does not let a client place its windows, so there only the size
//!   and the state come back, and the compositor picks the position.
//!
//! On Wayland, focusing the running Orbit from a second launch can only ask
//! for attention (the compositor marks the window) unless the launcher
//! passed an activation token: GPUI uses the token a process starts with,
//! and has no call to hand the second launch's token to the first.

use std::sync::OnceLock;
use std::time::Duration;

use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::notification::Notification;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::prefs::{self, WindowPlace};

/// Overrides the display server for one run: `x11` or `wayland`.
pub const ENV: &str = "ORBIT_DISPLAY";

/// The default window size.
pub const DEFAULT_SIZE: (f32, f32) = (1280., 820.);
/// The smallest window Orbit lays out for.
pub const MIN_SIZE: (f32, f32) = (720., 480.);

/// Which display server Orbit connects to on Linux.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DisplayServer {
    /// Wayland when the session has it, else X11.
    #[default]
    Wayland,
    /// X11, through XWayland under a Wayland session: the preview works.
    X11,
}

impl DisplayServer {
    pub const ALL: [Self; 2] = [Self::Wayland, Self::X11];

    pub fn key(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Wayland => "Wayland",
            // With Chrome, the preview works on Wayland too.
            Self::X11 if orbit_browser::chrome_browser().is_some() => "X11",
            Self::X11 => "X11 (needed for the built-in preview)",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "wayland" => Some(Self::Wayland),
            "x11" | "xwayland" => Some(Self::X11),
            _ => None,
        }
    }
}

/// The display server this launch uses: `ORBIT_DISPLAY`, else the setting.
/// Only Linux has a choice to make.
#[cfg(any(target_os = "linux", test))]
pub fn chosen(env: Option<&str>, setting: DisplayServer) -> DisplayServer {
    env.and_then(DisplayServer::from_key).unwrap_or(setting)
}

/// The application, connected the way the user chose (read before the
/// application exists, from `data_dir`).
#[cfg(target_os = "linux")]
pub fn application(data_dir: &std::path::Path) -> Application {
    let env = std::env::var(ENV).ok();
    let server = chosen(env.as_deref(), prefs::read_from(data_dir).display_server);
    let modes = match server {
        // GPUI picks Wayland first among the allowed modes when the session has it.
        DisplayServer::Wayland => WindowingModes::WAYLAND | WindowingModes::X11,
        DisplayServer::X11 => WindowingModes::X11,
    };
    gpui_kit::platform::linux(modes)
}

/// What the window runs on, as GPUI reported it at start ("Wayland", "X11";
/// empty off Linux).
static RUNNING: OnceLock<&'static str> = OnceLock::new();

/// Records the display server in use; call once the application runs.
pub fn init(cx: &App) {
    let _ = RUNNING.set(cx.compositor_name());
}

/// Whether the window is a native Wayland client.
pub fn on_wayland() -> bool {
    cfg!(target_os = "linux") && RUNNING.get().is_some_and(|name| *name == "Wayland")
}

// ── The window's place ───────────────────────────────────────────────────

/// Where the window opens: where it was, if that is still on a screen
/// (`screens`, empty when unknown); centred at its old size otherwise, or
/// where the platform places windows itself (`positions` false).
pub fn restored_bounds(
    place: Option<WindowPlace>,
    positions: bool,
    screens: &[Bounds<Pixels>],
    centered: impl Fn(Size<Pixels>) -> Bounds<Pixels>,
) -> WindowBounds {
    let Some(place) = place else {
        return WindowBounds::Windowed(centered(size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1))));
    };
    let size = size(px(place.width.max(MIN_SIZE.0)), px(place.height.max(MIN_SIZE.1)));
    let bounds = Bounds { origin: point(px(place.x), px(place.y)), size };
    // At least a corner big enough to grab must be on some screen.
    let visible = screens.iter().any(|screen| {
        let overlap = screen.intersect(&bounds);
        overlap.size.width >= px(120.) && overlap.size.height >= px(80.)
    });
    let bounds = if positions && place.positioned && visible { bounds } else { centered(size) };
    if place.fullscreen {
        WindowBounds::Fullscreen(bounds)
    } else if place.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

/// The bounds the window should open with.
pub fn initial_bounds(cx: &App) -> WindowBounds {
    let screens: Vec<Bounds<Pixels>> = cx.displays().iter().map(|d| d.bounds()).collect();
    let positions = !on_wayland();
    restored_bounds(prefs::get(cx).window, positions, &screens, |size| Bounds::centered(None, size, cx))
}

fn place_of(bounds: WindowBounds) -> WindowPlace {
    let (rect, maximized, fullscreen) = match bounds {
        WindowBounds::Windowed(rect) => (rect, false, false),
        WindowBounds::Maximized(rect) => (rect, true, false),
        WindowBounds::Fullscreen(rect) => (rect, false, true),
    };
    WindowPlace {
        x: f32::from(rect.origin.x),
        y: f32::from(rect.origin.y),
        width: f32::from(rect.size.width),
        height: f32::from(rect.size.height),
        maximized,
        fullscreen,
        positioned: true,
    }
}

/// The pending save of the window's place: a resize sends many changes,
/// and only where it ends up is written.
#[derive(Default)]
struct PendingSave {
    place: Option<WindowPlace>,
    _task: Option<Task<()>>,
}

impl Global for PendingSave {}

/// Remembers where the window is, shortly after it stops moving.
pub fn remember(window: &Window, cx: &mut App) {
    let mut place = place_of(window.window_bounds());
    if on_wayland() {
        // Wayland reports no position; keep the one X11 last saw, if any.
        let old = prefs::get(cx).window;
        place.positioned = old.is_some_and(|old| old.positioned);
        if let Some(old) = old {
            (place.x, place.y) = (old.x, old.y);
        }
    }
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(400)).await;
        cx.update(save_pending);
    });
    *cx.default_global::<PendingSave>() = PendingSave { place: Some(place), _task: Some(task) };
}

fn save_pending(cx: &mut App) {
    let Some(place) = cx.try_global::<PendingSave>().and_then(|p| p.place) else { return };
    cx.global_mut::<PendingSave>().place = None;
    prefs::update(cx, |p| p.window = Some(place));
}

/// Before the process ends (a quit, a restart): the window's place still
/// waiting for its save, and the preferences (a display server just
/// chosen, say), written at once. A background save would be cut off, and
/// a restarted Orbit reads them as soon as this one is gone.
pub fn flush(cx: &mut App) {
    save_pending(cx);
    prefs::save_now(cx);
}

// ── Settings ─────────────────────────────────────────────────────────────

/// Settings › General › Window: the display server, on Linux.
pub fn settings_groups() -> Vec<SettingGroup> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    let items = DisplayServer::ALL.iter().map(|s| (SharedString::from(s.key()), SharedString::from(s.label()))).collect();
    let field = SettingField::dropdown(
        items,
        |cx| SharedString::from(prefs::get(cx).display_server.key()),
        |picked: SharedString, cx| {
            let Some(server) = DisplayServer::from_key(&picked) else { return };
            if prefs::get(cx).display_server == server {
                return;
            }
            prefs::update(cx, |p| p.display_server = server);
            offer_restart(server, cx);
        },
    )
    .default_value(SharedString::from(DisplayServer::default().key()));
    let running = match RUNNING.get().copied().unwrap_or_default() {
        "" => String::new(),
        name => format!(" Orbit runs on {name} now."),
    };
    let overridden =
        std::env::var(ENV).ok().filter(|v| DisplayServer::from_key(v).is_some()).map(|v| format!(" {ENV}={v} overrides it for this run."));
    // The preview needs X11 only without Chrome (see Settings › General › Preview).
    let preview = match orbit_browser::chrome_browser() {
        Some((name, _)) => format!("the built-in preview shows pages with {name} on either."),
        None => "the built-in preview needs X11 (through XWayland) unless Chrome or Chromium is installed.".to_owned(),
    };
    vec![SettingGroup::new().title("Window").item(
        SettingItem::new("Display server", field)
            .description(format!(
                "Wayland runs Orbit natively; {preview} Applies the next time Orbit starts.{running}{}",
                overridden.unwrap_or_default()
            ))
            .keywords(["wayland", "x11", "xwayland", "display", "linux", "preview"]),
    )]
}

/// The setting changed: offer to restart now.
fn offer_restart(server: DisplayServer, cx: &mut App) {
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
    let name = match server {
        DisplayServer::Wayland => "Wayland",
        DisplayServer::X11 => "X11",
    };
    let _ = window.update(cx, |_, window, cx| {
        let note = Notification::info(format!("Orbit uses {name} from its next start."))
            .title("Display server changed")
            .id::<RestartNote>()
            .action(|_, _, cx| {
                Button::new("display-restart").small().label("Restart now").on_click(cx.listener(|note, _, window, cx| {
                    note.dismiss(window, cx);
                    restart(window, cx);
                }))
            });
        window.push_notification(note, cx);
    });
}

struct RestartNote;

/// The preview's "Switch to X11 and restart".
pub fn switch_to_x11(window: &mut Window, cx: &mut App) {
    prefs::update(cx, |p| p.display_server = DisplayServer::X11);
    restart(window, cx);
}

/// Restarts Orbit, asking first when that would stop agents running in
/// this window's own engine (the background host keeps its agents).
pub fn restart(window: &mut Window, cx: &mut App) {
    let Some(app) = cx.try_global::<crate::settings::SettingsModel>().map(|m| m.app().clone()) else { return };
    let working = {
        let app = app.read(cx);
        if app.runs_in_process() {
            app.state().threads.values().filter(|t| t.status == orbit_proto::ThreadStatus::Running).count()
        } else {
            0
        }
    };
    if working == 0 {
        relaunch(&app, window, cx);
        return;
    }
    // What happens to their turns follows Settings › General › Continue
    // turns cut off by a restart.
    let resumes = crate::settings::get(cx).sessions.resume_after_restart;
    let description = match (working == 1, resumes) {
        (true, true) => "The agent working in this window stops, and continues its turn when Orbit starts again.".to_owned(),
        (true, false) => "The agent working in this window stops. Send it a message to continue after Orbit starts again.".to_owned(),
        (false, true) => format!("The {working} agents working in this window stop, and continue their turns when Orbit starts again."),
        (false, false) => format!("The {working} agents working in this window stop. Send them a message to continue after Orbit starts again."),
    };
    window.open_alert_dialog(cx, move |alert, _, _| {
        let app = app.clone();
        alert.title("Restart Orbit now?").description(description.clone()).footer(
            DialogFooter::new()
                .child(Button::new("display-restart-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                .child(Button::new("display-restart-confirm").danger().label("Restart").on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    relaunch(&app, window, cx);
                })),
        )
    });
}

fn relaunch(app: &Entity<crate::app_state::AppState>, window: &mut Window, cx: &mut App) {
    let result = std::env::current_exe().and_then(|exe| {
        crate::settings::flush(cx);
        // The new process reads the setting, not this run's override.
        crate::host::relaunch_with(app, &exe, |command| {
            command.env_remove(ENV);
        }, cx)
    });
    if let Err(err) = result {
        window.push_notification(crate::notify::error(format!("Couldn’t restart Orbit: {err}")), cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, Pixels, Size, WindowBounds, point, px, size};

    use super::{DEFAULT_SIZE, DisplayServer, MIN_SIZE, WindowPlace, chosen, place_of, restored_bounds};

    fn centered(size: Size<Pixels>) -> Bounds<Pixels> {
        Bounds { origin: point(px(100.), px(50.)), size }
    }

    fn place(x: f32, y: f32) -> WindowPlace {
        WindowPlace { x, y, width: 1000., height: 700., maximized: false, fullscreen: false, positioned: true }
    }

    #[test]
    fn the_override_wins_over_the_setting() {
        assert_eq!(chosen(None, DisplayServer::Wayland), DisplayServer::Wayland);
        assert_eq!(chosen(Some("x11"), DisplayServer::Wayland), DisplayServer::X11);
        assert_eq!(chosen(Some("Wayland"), DisplayServer::X11), DisplayServer::Wayland);
        assert_eq!(chosen(Some("nonsense"), DisplayServer::X11), DisplayServer::X11);
    }

    #[test]
    fn the_window_comes_back_where_it_was_when_that_is_on_a_screen() {
        let screen = [Bounds { origin: point(px(0.), px(0.)), size: size(px(1920.), px(1080.)) }];
        let WindowBounds::Windowed(b) = restored_bounds(Some(place(300., 200.)), true, &screen, centered) else { panic!() };
        assert_eq!(b.origin, point(px(300.), px(200.)));
        assert_eq!(b.size, size(px(1000.), px(700.)));
        // Off every screen (a monitor unplugged): centred at the same size.
        let WindowBounds::Windowed(b) = restored_bounds(Some(place(4000., 200.)), true, &screen, centered) else { panic!() };
        assert_eq!(b.origin, point(px(100.), px(50.)));
        assert_eq!(b.size, size(px(1000.), px(700.)));
        // Wayland places windows itself: size only.
        let WindowBounds::Windowed(b) = restored_bounds(Some(place(300., 200.)), false, &screen, centered) else { panic!() };
        assert_eq!(b.origin, point(px(100.), px(50.)));
        // Only ever seen on Wayland: no position to go back to on X11.
        let unplaced = WindowPlace { positioned: false, ..place(0., 0.) };
        let WindowBounds::Windowed(b) = restored_bounds(Some(unplaced), true, &screen, centered) else { panic!() };
        assert_eq!(b.origin, point(px(100.), px(50.)));
    }

    #[test]
    fn maximised_and_first_runs() {
        let maximized = WindowPlace { maximized: true, ..place(0., 0.) };
        assert!(matches!(restored_bounds(Some(maximized), false, &[], centered), WindowBounds::Maximized(_)));
        let WindowBounds::Windowed(b) = restored_bounds(None, true, &[], centered) else { panic!() };
        assert_eq!(b.size, size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)));
        // A size below the minimum is raised to it.
        let tiny = WindowPlace { width: 10., height: 10., ..place(0., 0.) };
        let WindowBounds::Windowed(b) = restored_bounds(Some(tiny), false, &[], centered) else { panic!() };
        assert_eq!(b.size, size(px(MIN_SIZE.0), px(MIN_SIZE.1)));
    }

    #[test]
    fn places_round_trip_through_window_bounds() {
        let bounds = Bounds { origin: point(px(12.), px(34.)), size: size(px(900.), px(600.)) };
        assert_eq!(place_of(WindowBounds::Maximized(bounds)), WindowPlace { x: 12., y: 34., width: 900., height: 600., maximized: true, fullscreen: false, positioned: true });
    }
}
