//! Settings: the record the interface edits, how edits reach the engine, and
//! how they take effect; and the Settings screen.
//!
//! [`SettingsModel`] is a global so every view (and the settings page's
//! field closures, which only get `&App`) reads one copy. An edit:
//!
//! 1. replaces the local copy and takes effect at once (theme, zoom, motion;
//!    views that read the rest observe the global and re-render);
//! 2. is sent to the engine as `UpdateSettings` after a short pause, so
//!    typing a path costs one write, not one per keystroke;
//! 3. comes back as `SettingsChanged`, which is recognized as our own echo
//!    and ignored, so it never overwrites what the user typed meanwhile.
//!
//! A `SettingsChanged` from elsewhere (another client of the same host)
//! replaces the local copy when nothing local is pending.
//!
//! Which hosts to connect to is not engine state either: the client keeps
//! its list in `hosts.json` (see `crate::hosts`). `<data folder>/connection`,
//! the single remote host of older versions, is read once to migrate it.
//!
//! The screen: [`kit`] is what pages are made of, [`anatomy`] how they are
//! drawn, [`view`] the navigation and search around them, [`search`] the
//! index search and the command palette share. Pages are found by name
//! ([`nav::PAGES`]); [`open_at`] opens Settings at a page, section or row.

mod agent_editor;
pub(crate) mod agent_prefs;
mod agents;
mod anatomy;
mod appearance;
mod cards;
mod compaction;
mod controls;
mod custom_models;
mod keyboard;
pub mod kit;
mod maintenance;
mod nav;
mod outside;
mod pages;
mod providers;
mod threads;
pub(crate) use providers::open_sign_in;
pub mod search;
pub mod themes;
mod view;
mod telemetry;
mod trace;
mod thread_view;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

/// Pause after the last edit before it is sent to the engine.
const SAVE_DELAY: Duration = Duration::from_millis(400);

/// Interface zoom steps offered in the picker and by the zoom commands.
pub const ZOOM_STEPS: [u16; 7] = [75, 90, 100, 110, 125, 140, 150];

pub struct SettingsModel {
    app: Entity<AppState>,
    current: Settings,
    /// Edited here and not sent yet.
    dirty: bool,
    /// Sent and not echoed back yet.
    in_flight: Option<Settings>,
    save: Option<Task<()>>,
    /// Where this client keeps its own files.
    data_dir: PathBuf,
    /// The host came from `ORBIT_HOST`, which wins over the saved list.
    host_from_env: bool,
    /// Bytes under the data folder, once measured.
    storage: Option<u64>,
    measuring: Option<Task<()>>,
    /// Every place in Settings, for the command palette ([`search_index`]).
    index: Rc<Vec<search::Entry>>,
}

impl Global for SettingsModel {}

impl SettingsModel {
    /// The application state the settings belong to.
    pub fn app(&self) -> &Entity<AppState> {
        &self.app
    }
}

/// "Update to x.y.z" for an agent (Settings › Updates lists them all).
pub fn agent_update_button(app: &Entity<AppState>, instance: &str, name: &str, cx: &App) -> Option<AnyElement> {
    providers::update_button(app, instance, name, cx)
}

/// Where the client runs and connects, decided before the engine starts.
pub struct Startup {
    pub data_dir: PathBuf,
    pub host_from_env: bool,
}

pub fn init(app: Entity<AppState>, startup: Startup, cx: &mut App) {
    cx.set_global(SettingsModel {
        app,
        current: Settings::default(),
        dirty: false,
        in_flight: None,
        save: None,
        data_dir: startup.data_dir,
        host_from_env: startup.host_from_env,
        storage: None,
        measuring: None,
        index: Rc::default(),
    });
    // This computer's font families (prefs are read by now).
    let appearance = get(cx).appearance.clone();
    crate::theme::apply(&appearance, None, cx);
}

/// The current settings (defaults before the engine has answered).
pub fn get(cx: &App) -> &Settings {
    static DEFAULT: std::sync::OnceLock<Settings> = std::sync::OnceLock::new();
    match cx.try_global::<SettingsModel>() {
        Some(model) => &model.current,
        None => DEFAULT.get_or_init(Settings::default),
    }
}

/// Edits the settings: applies the change now and saves it shortly.
pub fn update(cx: &mut App, edit: impl FnOnce(&mut Settings)) {
    let Some(model) = cx.try_global::<SettingsModel>() else { return };
    let old = model.current.clone();
    let mut new = old.clone();
    edit(&mut new);
    if new == old {
        return;
    }
    cx.update_global::<SettingsModel, _>(|model, _| {
        model.current = new.clone();
        model.dirty = true;
    });
    apply_effects(&old, &new, cx);
    // Views that read settings while rendering (chat width, the composer's
    // hints, the page itself) pick the change up on this frame.
    cx.refresh_windows();
    let save = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DELAY).await;
        cx.update(flush);
    });
    cx.update_global::<SettingsModel, _>(|model, _| model.save = Some(save));
}

/// Sends pending edits to the engine now (also called at quit).
pub fn flush(cx: &mut App) {
    let Some(model) = cx.try_global::<SettingsModel>().filter(|m| m.dirty) else { return };
    let (settings, app) = (model.current.clone(), model.app.clone());
    cx.update_global::<SettingsModel, _>(|model, _| {
        model.dirty = false;
        model.in_flight = Some(settings.clone());
    });
    app.read(cx).send(Command::UpdateSettings { settings: Box::new(settings) });
}

/// The engine's settings arrived (snapshot or `SettingsChanged`).
pub fn receive(engine: Settings, cx: &mut App) {
    let Some(model) = cx.try_global::<SettingsModel>() else { return };
    if model.dirty {
        return; // our pending edit will replace them
    }
    if let Some(sent) = &model.in_flight {
        // Our own echo, possibly sanitized by the engine: keep the local
        // copy, which may hold text the user is still typing.
        let ours = sent.clone().sanitized() == engine;
        if ours {
            cx.update_global::<SettingsModel, _>(|model, _| model.in_flight = None);
        }
        return;
    }
    if model.current == engine {
        return;
    }
    let old = std::mem::replace(&mut cx.global_mut::<SettingsModel>().current, engine.clone());
    apply_effects(&old, &engine, cx);
    cx.refresh_windows();
}

fn apply_effects(old: &Settings, new: &Settings, cx: &mut App) {
    let (a, b) = (&old.appearance, &new.appearance);
    crate::format::set_clock(b.clock);
    let theme_changed = (a.mode, &a.light_theme, &a.dark_theme, a.ui_scale, a.code_font_size, a.terminal_font_size)
        != (b.mode, &b.light_theme, &b.dark_theme, b.ui_scale, b.code_font_size, b.terminal_font_size);
    if theme_changed {
        crate::theme::apply(b, None, cx);
    }
    if a.motion != b.motion {
        gpui_kit::base::set_reduce_motion_preference(
            match b.motion {
                Motion::System => gpui_kit::base::ReduceMotionPreference::System,
                Motion::Reduce => gpui_kit::base::ReduceMotionPreference::Reduce,
                Motion::Allow => gpui_kit::base::ReduceMotionPreference::Allow,
            },
            cx,
        );
    }
}

/// Re-applies the appearance now, for a change kept outside the settings
/// record (this computer's font families).
pub fn reapply_theme(cx: &mut App) {
    let appearance = get(cx).appearance.clone();
    crate::theme::apply(&appearance, None, cx);
}

/// Re-applies the appearance, for example after the system switched between
/// light and dark.
pub fn reapply_appearance(window: &mut Window, cx: &mut App) {
    let appearance = get(cx).appearance.clone();
    crate::theme::apply(&appearance, Some(window), cx);
}

/// Steps interface zoom by `step` positions of [`ZOOM_STEPS`]; 0 resets it.
pub fn zoom(step: i32, cx: &mut App) {
    update(cx, |s| {
        let scale = &mut s.appearance.ui_scale;
        *scale = if step == 0 {
            100
        } else {
            let at = ZOOM_STEPS.iter().position(|&z| z >= *scale).unwrap_or(ZOOM_STEPS.len() - 1) as i32;
            let exact = ZOOM_STEPS.get(at as usize) == Some(scale);
            let target = if step > 0 { at + if exact { 1 } else { 0 } } else { at - 1 };
            ZOOM_STEPS[target.clamp(0, ZOOM_STEPS.len() as i32 - 1) as usize]
        };
    });
}

/// Maximum width of the reading column (threads, inbox, home).
pub fn chat_column(cx: &App) -> Length {
    match get(cx).appearance.chat_width.rems() {
        Some(width) => rems(width).into(),
        None => relative(1.).into(),
    }
}

// ── The screen ───────────────────────────────────────────────────────────

/// The Settings screen.
pub fn page(app: Entity<AppState>, window: &mut Window, cx: &mut App) -> impl IntoElement {
    providers::ensure_loaded(&app, cx);
    view::render(&app, window, cx)
}

/// Moves the focus to the Settings search box (`/`, mod+F).
pub fn focus_search(window: &mut Window, cx: &mut App) {
    view::focus_search(window, cx);
}

/// One page by its name in the navigation.
fn build_page(title: &str, app: &Entity<AppState>, cx: &mut App) -> kit::SettingPage {
    let page = match title {
        nav::GENERAL => pages::general(app),
        nav::APPEARANCE => appearance::page(cx),
        nav::CHAT => pages::chat(),
        nav::COMPOSER => pages::composer(cx),
        crate::voice::settings::PAGE_TITLE => crate::voice::settings::page(cx),
        nav::NOTIFICATIONS => pages::notifications(),
        nav::THREADS => threads::page(app, cx),
        nav::KEYBOARD => keyboard::page(cx),
        nav::AGENTS => agents::page(app, cx),
        crate::usage::settings::PAGE_TITLE => crate::usage::settings::page(app, cx),
        crate::project::settings::PAGE_TITLE => crate::project::settings::page(app, cx),
        nav::WORKSPACE => pages::workspace(cx),
        crate::forge::source_control::PAGE_TITLE => crate::forge::source_control::page(app, cx),
        nav::DIFFS => pages::diffs(),
        crate::hosts::page::PAGE_TITLE => crate::hosts::page::page(app, cx),
        nav::INTEGRATIONS => pages::integrations(cx),
        crate::bots::page::PAGE_TITLE => crate::bots::page::page(app, cx),
        outside::PAGE_TITLE => outside::page(),
        crate::plugins::page::PAGE_TITLE => crate::plugins::page::page(app, cx),
        nav::MAINTENANCE => maintenance::page(app, cx),
        nav::DATA => pages::data(cx),
        crate::update::SETTINGS_PAGE_TITLE => crate::update::settings_page(cx),
        nav::ABOUT => pages::about(cx),
        other => unreachable!("no page builder for {other}"),
    };
    debug_assert_eq!(page.title().as_ref(), title, "a page's title is its name in the navigation");
    page
}

/// Every page, in the navigation's order (for search: a frame draws only
/// the page on show).
fn build_pages(app: &Entity<AppState>, cx: &mut App) -> Vec<kit::SettingPage> {
    nav::PAGES.iter().map(|nav| build_page(nav.title, app, cx)).collect()
}

/// Every place in Settings, as of the last [`refresh_index`].
pub fn search_index(cx: &App) -> Rc<Vec<search::Entry>> {
    cx.try_global::<SettingsModel>().map(|m| m.index.clone()).unwrap_or_default()
}

/// Builds every page to bring [`search_index`] up to date (the palette,
/// when it opens).
pub fn refresh_index(cx: &mut App) {
    let Some(app) = cx.try_global::<SettingsModel>().map(|m| m.app.clone()) else { return };
    let index = Rc::new(search::index(&build_pages(&app, cx)));
    cx.global_mut::<SettingsModel>().index = index;
}

/// Where the next opening of Settings lands: a page title, or a section or
/// row id ([`search::row_id`]).
#[derive(Default)]
struct Request(Option<SharedString>);

impl Global for Request {}

/// Opens Settings at a page, section or row; a row is scrolled to and
/// ringed.
pub fn open_at(target: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    cx.set_global(Request(Some(target.into())));
    window.dispatch_action(Box::new(crate::actions::OpenSettings), cx);
}

fn take_request(cx: &mut App) -> Option<SharedString> {
    cx.try_global::<Request>()?;
    cx.global_mut::<Request>().0.take()
}

/// The page Settings showed last, to open on it again.
struct LastPage(SharedString);

impl Global for LastPage {}

fn last_page(cx: &App) -> SharedString {
    cx.try_global::<LastPage>().map(|p| p.0.clone()).unwrap_or_else(|| nav::GENERAL.into())
}

fn remember_page(page: &SharedString, cx: &mut App) {
    cx.set_global(LastPage(page.clone()));
}

// ── Composer keys ────────────────────────────────────────────────────────

/// "Ctrl" or "⌘", as the platform names the secondary modifier.
pub fn mod_key() -> &'static str {
    if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" }
}

/// How the composer's send keys read: (send, alternate).
pub fn send_keys(cx: &App) -> (String, String) {
    match get(cx).composer.submit {
        SubmitKey::Enter => ("Enter".into(), format!("{}+Enter", mod_key())),
        SubmitKey::ModEnter => (format!("{}+Enter", mod_key()), format!("{}+Shift+Enter", mod_key())),
        // Enter while the message is one line; the composer names the key
        // for what is written.
        SubmitKey::ModEnterMultiline => ("Enter".into(), format!("{}+Shift+Enter", mod_key())),
    }
}

// ── Connection ───────────────────────────────────────────────────────────

const CONNECTION_FILE: &str = "connection";

/// Reads the connection older versions saved (`host=` and `token=` lines),
/// to move it into the host list.
pub fn read_connection(data_dir: &Path) -> RemoteSettings {
    let Ok(text) = std::fs::read_to_string(data_dir.join(CONNECTION_FILE)) else { return RemoteSettings::default() };
    let mut remote = RemoteSettings::default();
    for line in text.lines() {
        match line.split_once('=') {
            Some(("host", value)) => remote.host = value.trim().to_owned(),
            Some(("token", value)) => remote.token = value.trim().to_owned(),
            _ => {}
        }
    }
    remote
}

/// The host the window shows when it is not this computer, and whether
/// `ORBIT_HOST` set it.
pub fn connected_host(cx: &App) -> (Option<String>, bool) {
    let Some(model) = cx.try_global::<SettingsModel>() else { return (None, false) };
    let entry = model.app.read(cx).active_entry();
    ((!entry.is_local()).then(|| entry.label()), model.host_from_env)
}

// ── Data folder ──────────────────────────────────────────────────────────

pub fn data_dir(cx: &App) -> PathBuf {
    cx.try_global::<SettingsModel>()
        .map(|m| m.data_dir.clone())
        .unwrap_or_else(orbit_core::EngineOptions::default_data_dir)
}

pub fn storage(cx: &App) -> Option<u64> {
    cx.try_global::<SettingsModel>().and_then(|m| m.storage)
}

/// The managed policy the host applies (`orbit_proto::policy`), read when
/// Settings opens.
#[derive(Default)]
struct HostPolicy {
    state: PolicyState,
    _reading: Option<Task<()>>,
}

impl Global for HostPolicy {}

/// The host's managed policy, when it has one.
pub fn policy(cx: &App) -> Option<&PolicyState> {
    cx.try_global::<HostPolicy>().map(|p| &p.state).filter(|s| s.is_active())
}

/// Reads the host's managed policy again.
pub fn refresh_policy(cx: &mut App) {
    let Some(app) = cx.try_global::<SettingsModel>().map(|m| m.app.clone()) else { return };
    let task = app.update(cx, |app, cx| app.call(Command::Policy, cx));
    let reading = cx.spawn(async move |cx| {
        let reply = task.await;
        cx.update(|cx| {
            if let Ok(Reply::Policy(state)) = reply {
                cx.default_global::<HostPolicy>().state = *state;
                cx.refresh_windows();
            }
        });
    });
    cx.default_global::<HostPolicy>()._reading = Some(reading);
}

/// Measures the data folder in the background.
pub fn measure_storage(cx: &mut App) {
    // The cleanup's preview and last runs go with it, and the policy.
    maintenance::refresh(cx);
    refresh_policy(cx);
    let dir = data_dir(cx);
    let task = cx.spawn(async move |cx| {
        let bytes = cx.background_spawn(async move { folder_size(&dir) }).await;
        cx.update(|cx| {
            if cx.has_global::<SettingsModel>() {
                let model = cx.global_mut::<SettingsModel>();
                model.storage = Some(bytes);
                model.measuring = None;
            }
            cx.refresh_windows();
        });
    });
    if cx.has_global::<SettingsModel>() {
        cx.global_mut::<SettingsModel>().measuring = Some(task);
    }
}

fn folder_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            // `file_type` does not follow links, so a link never loops.
            match entry.file_type() {
                Ok(t) if t.is_dir() => stack.push(entry.path()),
                Ok(t) if t.is_file() => total += entry.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would bring in `gpui_kit::test` in place of `#[test]`.
    use super::{CONNECTION_FILE, folder_size, read_connection};
    use orbit_proto::RemoteSettings;

    #[test]
    fn the_old_connection_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_connection(dir.path()), RemoteSettings::default());
        std::fs::write(dir.path().join(CONNECTION_FILE), "host=ws://box:7840/
token=abc
").unwrap();
        assert_eq!(read_connection(dir.path()), RemoteSettings { host: "ws://box:7840/".into(), token: "abc".into() });
    }

    #[test]
    fn folder_size_counts_nested_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/b/c"), [0u8; 100]).unwrap();
        std::fs::write(dir.path().join("d"), [0u8; 20]).unwrap();
        assert_eq!(folder_size(dir.path()), 120);
    }
}
