//! SnapShot: a global shortcut captures the window in front (any app) into
//! the open thread's draft, as an image with the app's name, the window's
//! title and, optionally, its text from the accessibility tree.
//!
//! * **Shortcut** (Settings › General › SnapShot): a chord such as ⌘⇧2,
//!   refused when it needs a modifier, the system uses it, Orbit uses it,
//!   or another app holds it. macOS and Windows register it themselves
//!   ([`hotkey`]); on Linux the desktop's shortcut runs
//!   `xdg-open orbit://snapshot` (GNOME's is set up from the settings).
//! * **Capture** ([`capture`]): per system and, on Linux, per desktop.
//! * **Feedback**: a short sound, a flash of the Orbit window and a
//!   thumbnail that slides in, each with its own switch.
//! * **Crash-safe** ([`pending`]): a capture is on disk before it is added
//!   to a draft and removed once it is; captures left over (a crash, or no
//!   thread open to take them) go to the next thread shown.

pub mod capture;
pub mod hotkey;
pub mod pending;
pub mod shortcut;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::ThreadId;
use serde::{Deserialize, Serialize};

use crate::composer::{Composer, ContextChip};
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};
use shortcut::Chord;

/// Settings › General › SnapShot (per computer).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapshotPrefs {
    pub enabled: bool,
    /// [`Chord::text`].
    pub shortcut: String,
    /// Add the window's text from its accessibility tree.
    pub accessibility: bool,
    pub sound: bool,
    pub flash: bool,
    pub animation: bool,
}

impl Default for SnapshotPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            shortcut: shortcut::default_text().to_owned(),
            accessibility: true,
            sound: true,
            flash: true,
            animation: true,
        }
    }
}

/// How long a delivered capture stays on disk (the draft stores it meanwhile).
const KEEP_AFTER_DELIVERY: Duration = Duration::from_secs(15);
/// How long the flash and the thumbnail show.
const FLASH_FOR: Duration = Duration::from_millis(180);
const THUMBNAIL_FOR: Duration = Duration::from_millis(1600);

/// SnapShot's state for the app.
struct Snapshot {
    data_dir: PathBuf,
    hotkey: Option<hotkey::Hotkey>,
    /// Why the shortcut isn't registered, when it was asked to be.
    problem: Option<String>,
    /// The thread whose draft takes captures: the one on screen.
    target: Option<ThreadId>,
    /// Captures on disk not yet in a draft.
    waiting: Vec<pending::Pending>,
    busy: bool,
    /// The flash and the thumbnail of the last capture.
    flashed: Option<Instant>,
    thumbnail: Option<(std::sync::Arc<Image>, Instant)>,
    _presses: Task<()>,
}

impl Global for Snapshot {}

/// Sets SnapShot up: the shortcut from the preferences, and captures left
/// on disk by an earlier run.
pub fn init(data_dir: &Path, cx: &mut App) {
    let waiting = pending::list(&pending::folder(data_dir));
    let (pressed_tx, mut pressed) = futures::channel::mpsc::unbounded::<()>();
    let presses = cx.spawn(async move |cx| {
        while pressed.next().await.is_some() {
            cx.update(take);
        }
    });
    cx.set_global(Snapshot {
        data_dir: data_dir.to_owned(),
        hotkey: None,
        problem: None,
        target: None,
        waiting,
        busy: false,
        flashed: None,
        thumbnail: None,
        _presses: presses,
    });
    cx.set_global(Presses(pressed_tx));
    apply(cx);
}

/// Where hot key presses go.
struct Presses(futures::channel::mpsc::UnboundedSender<()>);

impl Global for Presses {}

fn prefs(cx: &App) -> SnapshotPrefs {
    crate::prefs::get(cx).snapshot.clone()
}

/// Registers the shortcut the preferences name (or none), keeping why it
/// couldn't be.
pub fn apply(cx: &mut App) {
    if !cx.has_global::<Snapshot>() {
        return;
    }
    let prefs = prefs(cx);
    cx.global_mut::<Snapshot>().hotkey = None;
    let problem = if !prefs.enabled || !hotkey::supported() {
        None
    } else {
        match Chord::parse(&prefs.shortcut) {
            None => Some(shortcut::Problem::Unreadable.to_string()),
            Some(chord) => match chord.problem(orbit_bindings(cx)) {
                Some(problem) => Some(problem.to_string()),
                None => {
                    let pressed = cx.global::<Presses>().0.clone();
                    match hotkey::register(&chord, pressed) {
                        Ok(hotkey) => {
                            cx.global_mut::<Snapshot>().hotkey = Some(hotkey);
                            None
                        }
                        Err(err) => Some(err),
                    }
                }
            },
        }
    };
    cx.global_mut::<Snapshot>().problem = problem;
    cx.refresh_windows();
}

/// Orbit's own shortcuts, as chord texts and the commands they run.
fn orbit_bindings(cx: &App) -> Vec<(String, String)> {
    crate::keymap::live_bindings(cx)
        .into_iter()
        .filter(|b| !b.keys.trim().contains(' '))
        .map(|b| (b.keys.clone(), b.action.to_string()))
        .collect()
}

/// Why the shortcut isn't working, if it isn't.
pub fn problem(cx: &App) -> Option<String> {
    cx.try_global::<Snapshot>().and_then(|s| s.problem.clone())
}

/// The thread on screen, whose draft takes captures; captures waiting go
/// to it now.
pub fn set_target(thread: Option<ThreadId>, cx: &mut App) {
    let Some(state) = cx.try_global::<Snapshot>() else { return };
    if state.target == thread {
        return;
    }
    cx.global_mut::<Snapshot>().target = thread;
    deliver(cx);
}

/// The thread on screen (the first, with tiles).
pub fn shown_thread(cx: &App) -> Option<ThreadId> {
    cx.try_global::<Snapshot>().and_then(|s| s.target)
}

/// Captures the window in front (the shortcut, or `orbit://snapshot`).
pub fn take(cx: &mut App) {
    let Some(state) = cx.try_global::<Snapshot>() else { return };
    if state.busy {
        return;
    }
    let prefs = prefs(cx);
    let data_dir = state.data_dir.clone();
    cx.global_mut::<Snapshot>().busy = true;
    let scratch = data_dir.join("snapshots");
    let capturing = cx.background_spawn(async move {
        let captured = capture::foreground(prefs.accessibility, &scratch)?;
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let id = pending::save(&pending::folder(&data_dir), &captured, at).map_err(|e| format!("Couldn’t keep the capture: {e}"))?;
        Ok::<_, String>(pending::Pending { id, captured, at })
    });
    cx.spawn(async move |cx| {
        let result = capturing.await;
        let _ = cx.update(|cx| {
            cx.global_mut::<Snapshot>().busy = false;
            match result {
                Ok(capture) => {
                    feedback(&capture.captured, cx);
                    cx.global_mut::<Snapshot>().waiting.push(capture);
                    deliver(cx);
                }
                Err(err) => notify(gpui_kit::component::notification::Notification::error(err).title("SnapShot"), cx),
            }
        });
    })
    .detach();
}

/// The sound, the flash and the thumbnail, as the preferences say.
fn feedback(captured: &capture::Captured, cx: &mut App) {
    let prefs = prefs(cx);
    if prefs.sound {
        crate::sounds::play(crate::sounds::Tone::Capture);
    }
    let now = Instant::now();
    let state = cx.global_mut::<Snapshot>();
    if prefs.flash {
        state.flashed = Some(now);
    }
    if prefs.animation {
        state.thumbnail = Some((std::sync::Arc::new(Image::from_bytes(ImageFormat::Png, captured.png.clone())), now));
    }
    cx.refresh_windows();
    // Repaint once they are over.
    cx.spawn(async move |cx| {
        cx.background_executor().timer(THUMBNAIL_FOR).await;
        let _ = cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

/// Puts waiting captures into the target thread's draft; each leaves the
/// disk a moment after the draft has stored it.
fn deliver(cx: &mut App) {
    let state = cx.global::<Snapshot>();
    let Some(thread) = state.target else { return };
    if state.waiting.is_empty() {
        return;
    }
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
    let waiting = std::mem::take(&mut cx.global_mut::<Snapshot>().waiting);
    let folder = pending::folder(&cx.global::<Snapshot>().data_dir);
    let mut left = Vec::new();
    let mut delivered = Vec::new();
    for capture in waiting {
        let chip = chip(&capture.captured);
        let added = window.update(cx, |_, window, cx| Composer::add_context_to(thread, vec![chip], window, cx)).unwrap_or(false);
        if added { delivered.push(capture.id) } else { left.push(capture) }
    }
    cx.global_mut::<Snapshot>().waiting.extend(left);
    if !delivered.is_empty() {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(KEEP_AFTER_DELIVERY).await;
            for id in delivered {
                pending::remove(&folder, &id);
            }
        })
        .detach();
    }
}

/// The composer chip for a capture.
pub fn chip(captured: &capture::Captured) -> ContextChip {
    ContextChip::WindowCapture {
        app: captured.app.clone(),
        title: captured.title.clone(),
        png: captured.png.clone().into(),
        text: captured.text.clone(),
    }
}

/// The text beside a window capture: which app and window, and its text.
pub fn digest(app: &str, title: &str, image: &str, text: Option<&str>) -> String {
    let what = match (app.trim(), title.trim()) {
        ("", "") => "a window".to_owned(),
        (app, "") => format!("{app}’s window"),
        ("", title) => format!("the window “{title}”"),
        (app, title) => format!("{app}’s window “{title}”"),
    };
    let mut out = format!("Capture of {what}: `{image}`.\n");
    if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
        out.push_str("\nIts text, from the accessibility tree:\n\n```\n");
        out.push_str(text.trim_end());
        out.push_str("\n```\n");
    }
    out
}

fn notify(note: gpui_kit::component::notification::Notification, cx: &mut App) {
    if let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) {
        let _ = window.update(cx, |_, window, cx| window.push_notification(note, cx));
    }
}

/// The flash over the window and the thumbnail sliding in, while they last.
pub fn overlay(cx: &App) -> Option<AnyElement> {
    let state = cx.try_global::<Snapshot>()?;
    let theme = cx.theme();
    let flash = state.flashed.filter(|at| at.elapsed() < FLASH_FOR);
    let thumbnail = state.thumbnail.as_ref().filter(|(_, at)| at.elapsed() < THUMBNAIL_FOR);
    if flash.is_none() && thumbnail.is_none() {
        return None;
    }
    let key = state.flashed.or(thumbnail.map(|t| t.1)).map(|at| at.elapsed().as_nanos()).unwrap_or(0);
    Some(
        div()
            .absolute()
            .size_full()
            .top_0()
            .left_0()
            .when(flash.is_some(), |this| {
                this.child(
                    div()
                        .absolute()
                        .size_full()
                        .bg(theme.foreground)
                        .with_animation(
                            ElementId::Name(format!("snapshot-flash-{key}").into()),
                            Animation::new(FLASH_FOR),
                            |el, delta| el.opacity(0.25 * (1. - delta)),
                        ),
                )
            })
            .when_some(thumbnail, |this, (image, _)| {
                this.child(
                    div()
                        .absolute()
                        .right_4()
                        .bottom_4()
                        .w(px(220.))
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .shadow_lg()
                        .overflow_hidden()
                        .child(img(ImageSource::Image(image.clone())).w_full().h(px(130.)).object_fit(ObjectFit::Contain))
                        .with_animation(
                            ElementId::Name(format!("snapshot-thumbnail-{key}").into()),
                            Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
                            |el, delta| el.mb(px(-40. * (1. - delta))).opacity(delta),
                        ),
                )
            })
            .into_any_element(),
    )
}

/// What a person binds on a Linux desktop to take a capture.
pub const LINUX_COMMAND: &str = "xdg-open orbit://snapshot";

/// Adds a GNOME custom shortcut for `chord` that runs [`LINUX_COMMAND`].
pub fn setup_gnome(chord: &Chord) -> Result<(), String> {
    let base = "org.gnome.settings-daemon.plugins.media-keys";
    let path = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/orbit-snapshot/";
    let list = std::process::Command::new("gsettings")
        .args(["get", base, "custom-keybindings"])
        .output()
        .map_err(|e| format!("gsettings isn’t available: {e}"))?;
    let current = String::from_utf8_lossy(&list.stdout).trim().to_owned();
    let updated = gnome_list_with(&current, path);
    let binding = gnome_accelerator(chord);
    let schema = format!("{base}.custom-keybinding:{path}");
    for args in [
        vec!["set", base, "custom-keybindings", updated.as_str()],
        vec!["set", schema.as_str(), "name", "Orbit SnapShot"],
        vec!["set", schema.as_str(), "command", LINUX_COMMAND],
        vec!["set", schema.as_str(), "binding", binding.as_str()],
    ] {
        let status = std::process::Command::new("gsettings").args(&args).status().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("GNOME refused the shortcut.".into());
        }
    }
    Ok(())
}

/// GNOME's list of custom shortcut paths with `path` in it once.
pub fn gnome_list_with(current: &str, path: &str) -> String {
    let inner = current.trim().trim_start_matches("@as").trim().trim_start_matches('[').trim_end_matches(']');
    let mut paths: Vec<String> =
        inner.split(',').map(|p| p.trim().trim_matches('\'').to_owned()).filter(|p| !p.is_empty()).collect();
    if !paths.iter().any(|p| p == path) {
        paths.push(path.to_owned());
    }
    format!("[{}]", paths.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", "))
}

/// A chord as GNOME writes it: `<Control><Shift>2`.
pub fn gnome_accelerator(chord: &Chord) -> String {
    let mut out = String::new();
    for (on, name) in [(chord.ctrl, "<Control>"), (chord.alt, "<Alt>"), (chord.shift, "<Shift>"), (chord.cmd, "<Super>")] {
        if on {
            out.push_str(name);
        }
    }
    let key = chord.text();
    out.push_str(key.rsplit('-').next().unwrap_or_default());
    out
}

/// Settings › General › SnapShot.
pub fn settings_groups() -> Vec<SettingGroup> {
    let update = |edit: fn(&mut SnapshotPrefs, bool)| {
        move |on: bool, cx: &mut App| {
            crate::prefs::update(cx, |p| edit(&mut p.snapshot, on));
            apply(cx);
        }
    };
    let shortcut_note = if hotkey::supported() {
        "A modifier and a key, such as cmd-shift-2 or ctrl-alt-s. Orbit checks it against the system’s shortcuts, its own and other apps’."
    } else {
        "Linux: Orbit can’t take a global shortcut itself. On GNOME, Set up adds this one to Settings › Keyboard; elsewhere bind your desktop’s shortcut to: xdg-open orbit://snapshot"
    };
    let mut group = SettingGroup::new().title("SnapShot").items([
        SettingItem::new("Capture the window in front", SettingField::switch(|cx| prefs(cx).enabled, update(|p, on| p.enabled = on)))
            .description("A global shortcut adds a screenshot of the app you are in, its name and its window’s title to the open thread’s draft.")
            .keywords(["snapshot", "capture", "screenshot", "window", "global shortcut"]),
        SettingItem::new(
            "Shortcut",
            SettingField::input(
                |cx| SharedString::from(prefs(cx).shortcut),
                |text: SharedString, cx| {
                    crate::prefs::update(cx, |p| p.snapshot.shortcut = text.trim().to_owned());
                    apply(cx);
                },
            ),
        )
        .description(shortcut_note)
        .footer(|_, cx| {
            let problem = problem(cx);
            div().when_some(problem, |this, problem| this.text_xs().text_color(cx.theme().danger).child(problem))
        })
        .keywords(["snapshot", "shortcut", "hotkey"]),
        SettingItem::new("Include the window’s text", SettingField::switch(|cx| prefs(cx).accessibility, update(|p, on| p.accessibility = on)))
            .description("Reads the window’s text from its accessibility tree (macOS asks for Accessibility access; Windows uses UI Automation) and adds it beside the image.")
            .keywords(["snapshot", "accessibility", "text"]),
        SettingItem::new("Sound", SettingField::switch(|cx| prefs(cx).sound, update(|p, on| p.sound = on)))
            .description("A short pop when a capture is taken.")
            .keywords(["snapshot", "sound"]),
        SettingItem::new("Flash", SettingField::switch(|cx| prefs(cx).flash, update(|p, on| p.flash = on)))
            .description("Flashes the Orbit window when a capture is taken.")
            .keywords(["snapshot", "flash"]),
        SettingItem::new("Thumbnail", SettingField::switch(|cx| prefs(cx).animation, update(|p, on| p.animation = on)))
            .description("Slides a thumbnail of the capture into the corner of the Orbit window.")
            .keywords(["snapshot", "animation", "thumbnail"]),
    ]);
    if !hotkey::supported() {
        group = group.item(
            SettingItem::render(|_, _, _| {
                gpui_kit::component::button::Button::new("snapshot-gnome")
                    .label("Set up on GNOME")
                    .on_click(|_, window, cx| {
                        let chord = Chord::parse(&prefs(cx).shortcut);
                        let result = match chord {
                            Some(chord) => setup_gnome(&chord),
                            None => Err(shortcut::Problem::Unreadable.to_string()),
                        };
                        let note = match result {
                            Ok(()) => gpui_kit::component::notification::Notification::success("The shortcut is in GNOME’s keyboard settings."),
                            Err(err) => gpui_kit::component::notification::Notification::error(err),
                        };
                        window.push_notification(note, cx);
                    })
            })
            .titled("GNOME shortcut")
            .description(format!("Adds a custom shortcut that runs {LINUX_COMMAND}. Detected desktop: {}.", capture::Desktop::detect().label())),
        );
    }
    vec![group]
}

#[cfg(test)]
mod tests {
    use super::{Chord, SnapshotPrefs, digest, gnome_accelerator, gnome_list_with};

    #[test]
    fn captures_read_as_app_window_and_text() {
        assert_eq!(digest("Safari", "Docs", "capture.png", None), "Capture of Safari’s window “Docs”: `capture.png`.\n");
        assert_eq!(
            digest("", "", "c.png", Some("AXButton \"Go\"\n")),
            "Capture of a window: `c.png`.\n\nIts text, from the accessibility tree:\n\n```\nAXButton \"Go\"\n```\n"
        );
        assert!(digest("Notes", "", "n.png", Some("  ")).starts_with("Capture of Notes’s window: `n.png`."));
    }

    #[test]
    fn gnome_shortcuts_are_added_once() {
        let path = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/orbit-snapshot/";
        assert_eq!(gnome_list_with("@as []", path), format!("['{path}']"));
        let other = "['/a/']";
        assert_eq!(gnome_list_with(other, path), format!("['/a/', '{path}']"));
        assert_eq!(gnome_list_with(&gnome_list_with(other, path), path), format!("['/a/', '{path}']"));
        assert_eq!(gnome_accelerator(&Chord::parse("ctrl-shift-2").unwrap()), "<Control><Shift>2");
    }

    #[test]
    fn preferences_start_off_with_feedback_on() {
        let prefs = SnapshotPrefs::default();
        assert!(!prefs.enabled && prefs.accessibility && prefs.sound && prefs.flash && prefs.animation);
        assert!(Chord::parse(&prefs.shortcut).is_some());
    }
}
