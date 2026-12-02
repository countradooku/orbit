//! This computer's shell preferences: what the window remembers about how
//! the user arranged it, and choices that belong to this desktop rather than
//! to the engine (a remote host's other clients should not start beeping).
//!
//! Kept in `<data folder>/shell.json`, written atomically and only when a
//! value actually changes.

use std::path::{Path, PathBuf};

use gpui_kit::*;
use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "shell.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellPrefs {
    /// The interface language (`crate::i18n`): a code, or empty for the
    /// computer's.
    pub language: String,
    /// Sounds for notes while Orbit is in the background (all off when
    /// false); which kinds, in `sound_kinds`.
    pub sounds: bool,
    /// Sidebar grouped by project rather than by what threads need.
    pub group_by_project: bool,
    /// Sidebar sections the user closed (open by default) or opened (the
    /// Snoozed and Settled shelves), by name.
    pub toggled_sections: Vec<String>,
    /// Where files open (`crate::files::editor`): an editor's id, `system`
    /// or `custom`; empty picks the first editor found.
    pub editor: String,
    /// The custom editor command, with `{file}`, `{line}`, `{column}` and
    /// `{folder}`.
    pub editor_command: String,
    /// Dictation: the model, the microphone, the shortcut's mode (Settings ›
    /// Voice). This computer's, like the microphone it names.
    pub voice: crate::voice::VoicePrefs,
    /// Keys the user gave project run targets (the script editor).
    pub target_keys: Vec<TargetKey>,
    /// Linux: the display server the next launch connects to
    /// (`crate::display`); `ORBIT_DISPLAY` overrides it for one run.
    pub display_server: crate::display::DisplayServer,
    /// Where the window was, to open there next time (`crate::display`).
    pub window: Option<WindowPlace>,
    /// Ask before quitting while agents work.
    pub confirm_quit: bool,
    /// What the quit shortcut does (hold, press twice, or at once).
    pub quit_key: crate::quit_key::QuitKey,
    /// What the command palette picked lately and for which queries, to
    /// rank by (`crate::palette`).
    pub palette: crate::palette::PaletteMemory,
    /// Models starred in the composer's model picker, in the order starred.
    pub favourite_models: Vec<FavouriteModel>,
    /// The projects the sidebar shows, by id (0: threads without a
    /// project); empty shows them all.
    pub sidebar_projects: Vec<u64>,
    /// Font families (Settings › Appearance › Text). Kept per computer:
    /// the fonts installed differ from one to the next.
    pub fonts: FontPrefs,
    /// Projects pinned to the top of the sidebar and the pickers, by id,
    /// in the order pinned. This computer's choice, like the sidebar's
    /// filter.
    pub pinned_projects: Vec<u64>,
    /// Code blocks in replies wrap long lines (Settings › Chat); off, they
    /// keep each line whole and scroll sideways. A reply's own toggle
    /// overrides it while the thread is open.
    pub wrap_code: bool,
    /// A release build offered to open `orbit://` links already
    /// (`crate::url_scheme`): it does so once.
    pub url_scheme_offered: bool,
    /// What renders the preview browser's pages (`crate::thread::browser`):
    /// it depends on what is installed here.
    pub preview_engine: crate::thread::browser::PreviewEngine,
    /// How much of the agent's work the timeline shows (Settings › Chat).
    pub tool_calls: ToolVisibility,
    /// When each thread was last left, by id (Unix ms): the timeline marks
    /// where activity since then begins. The newest [`MAX_VISITS`] only.
    pub visits: Vec<(u64, u64)>,
    /// The review's choices on this computer, and each thread's last scope
    /// (`crate::review::scopes`).
    pub review: crate::review::ReviewShellPrefs,
    /// The sidebar's width as last dragged, in pixels; `None` is the
    /// default. Read through [`ShellPrefs::sidebar_width`], which keeps it
    /// in range.
    pub sidebar_width: Option<f32>,
    /// The composer helps write Markdown (Settings › Composer): lists
    /// continue and nest, code blocks indent and close, a fence offers
    /// languages (`crate::composer` `markdown`). Off, it is a plain text box.
    pub markdown_editing: bool,
    /// Misspelt words in the composer are underlined, with suggestions in
    /// the right-click menu (Settings › Composer; `crate::composer` `spell`).
    pub spell_check: bool,
    /// The `/` menu lists the agent's skills beside its commands (Settings ›
    /// Composer); off, skills are only under `$`.
    pub skills_in_slash_menu: bool,
    /// After a turn, guess the next prompt and offer it in the empty
    /// composer (Settings › Composer). Off by default: one quick model call
    /// per turn.
    pub suggest_prompts: bool,
    /// The preview's search engine and what new pages start with
    /// (`crate::thread::browser::PreviewPrefs`).
    pub preview: crate::thread::browser::PreviewPrefs,
    /// Which kinds of note play their tone (`crate::sounds`).
    pub sound_kinds: crate::sounds::SoundPrefs,
    /// Where web links in replies open (Settings › Chat › Open links).
    pub link_target: LinkTarget,
    /// Where subagents, side chats and linked threads open (Settings ›
    /// Chat).
    pub side_thread_target: crate::thread::view_prefs::SideThreadTarget,
    /// What the screen reader hears about the open thread (Settings › Chat).
    pub announcements: crate::thread::view_prefs::Announcements,
    /// The thread details card's items and order (Settings › Chat).
    pub thread_details: crate::thread::view_prefs::DetailsPrefs,
    /// The sidebar's Working section (Settings › Threads): threads at work
    /// gather there, and Recent lists the latest to come back first, so
    /// arranging Recent by hand pauses. Off, working threads stay in
    /// Recent, in the order set there.
    pub working_section: bool,
    /// The sidebar was hidden (mod-b, or dragged narrower than its
    /// minimum): the next window opens without it.
    pub sidebar_hidden: bool,
    /// What a sidebar thread card shows on which line
    /// (`crate::row_layout`); empty is the default card.
    pub row_layout: crate::row_layout::StoredRowLayout,
    /// SnapShot: the global capture shortcut and its feedback (`crate::snapshot`).
    pub snapshot: crate::snapshot::SnapshotPrefs,
    /// What other machines may do through this one's host sign-in, by
    /// machine (`crate::forge::hosts::Routing`).
    pub pr_routing: Vec<(String, crate::forge::hosts::Routing)>,
}

/// Where a web link clicked in a reply opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkTarget {
    /// The system's browser.
    #[default]
    System,
    /// The thread's preview browser, beside the conversation.
    Preview,
}

/// Threads whose last visit is remembered.
pub const MAX_VISITS: usize = 300;

/// How much of the agent's work the timeline shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolVisibility {
    /// Every step.
    #[default]
    ShowAll,
    /// Only steps that failed, were stopped or still run.
    HideSuccessful,
    /// No steps; subagents, questions and approvals stay.
    HideAll,
    /// Only your messages, each turn's answer and what needs you.
    Zen,
}

impl ToolVisibility {
    pub const ALL: [ToolVisibility; 4] =
        [ToolVisibility::ShowAll, ToolVisibility::HideSuccessful, ToolVisibility::HideAll, ToolVisibility::Zen];

    pub fn label(self) -> &'static str {
        match self {
            ToolVisibility::ShowAll => "Show all",
            ToolVisibility::HideSuccessful => "Hide successful",
            ToolVisibility::HideAll => "Hide all",
            ToolVisibility::Zen => "Zen",
        }
    }
}

/// The sidebar's default width and the range it can be dragged in.
pub const SIDEBAR_WIDTH: f32 = 272.;
pub const SIDEBAR_MIN: f32 = 208.;
pub const SIDEBAR_MAX: f32 = 440.;

impl ShellPrefs {
    /// The sidebar's width, within its range (a file edited by hand, or a
    /// width saved by a build with another range, can't break the layout).
    pub fn sidebar_width(&self) -> f32 {
        match self.sidebar_width {
            Some(w) if w.is_finite() => w.clamp(SIDEBAR_MIN, SIDEBAR_MAX),
            _ => SIDEBAR_WIDTH,
        }
    }

    pub fn is_pinned(&self, project: u64) -> bool {
        self.pinned_projects.contains(&project)
    }

    /// Pins or unpins a project; a pinned one goes last among the pins.
    pub fn set_pinned(&mut self, project: u64, pinned: bool) {
        self.pinned_projects.retain(|p| *p != project);
        if pinned {
            self.pinned_projects.push(project);
        }
    }

    /// Where a project sorts: pinned ones first, in the order pinned, then
    /// the rest as they were.
    pub fn pin_rank(&self, project: u64) -> usize {
        self.pinned_projects.iter().position(|p| *p == project).unwrap_or(usize::MAX)
    }

    /// When `thread` was last left, if remembered.
    pub fn visit(&self, thread: u64) -> Option<u64> {
        self.visits.iter().find(|(t, _)| *t == thread).map(|(_, ms)| *ms)
    }

    /// Remembers leaving `thread` at `ms`; the oldest visit goes past
    /// [`MAX_VISITS`].
    pub fn set_visit(&mut self, thread: u64, ms: u64) {
        self.visits.retain(|(t, _)| *t != thread);
        self.visits.push((thread, ms));
        if self.visits.len() > MAX_VISITS {
            let drop = self.visits.len() - MAX_VISITS;
            self.visits.drain(..drop);
        }
    }
}

/// Font families by role; an empty name means the theme's own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontPrefs {
    /// Interface text.
    pub interface: String,
    /// Code, diffs and command output.
    pub code: String,
    /// Terminals; empty follows the code font.
    pub terminal: String,
}

/// A starred model: a provider instance's id and the model's slug.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavouriteModel {
    pub instance: String,
    pub model: String,
}

/// The window's last size, position and state. The position is not used
/// where the platform places windows itself (Wayland).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
    #[serde(default)]
    pub fullscreen: bool,
    /// Whether `x` and `y` are a place the window really was: a window only
    /// ever seen on Wayland, which reports no position, has none.
    #[serde(default)]
    pub positioned: bool,
}

/// A run target's own key: `keys` as GPUI writes them (`ctrl-shift-d`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetKey {
    pub project: u64,
    pub target: String,
    pub keys: String,
}

impl Default for ShellPrefs {
    fn default() -> Self {
        Self {
            language: String::new(),
            sounds: true,
            group_by_project: false,
            toggled_sections: Vec::new(),
            editor: String::new(),
            editor_command: String::new(),
            voice: crate::voice::VoicePrefs::default(),
            target_keys: Vec::new(),
            display_server: Default::default(),
            window: None,
            confirm_quit: true,
            quit_key: Default::default(),
            palette: crate::palette::PaletteMemory::default(),
            favourite_models: Vec::new(),
            sidebar_projects: Vec::new(),
            fonts: FontPrefs::default(),
            pinned_projects: Vec::new(),
            wrap_code: true,
            url_scheme_offered: false,
            preview_engine: Default::default(),
            tool_calls: ToolVisibility::default(),
            visits: Vec::new(),
            review: Default::default(),
            sidebar_width: None,
            markdown_editing: true,
            spell_check: true,
            skills_in_slash_menu: true,
            suggest_prompts: false,
            preview: Default::default(),
            sound_kinds: Default::default(),
            link_target: LinkTarget::System,
            side_thread_target: Default::default(),
            announcements: Default::default(),
            thread_details: Default::default(),
            working_section: true,
            sidebar_hidden: false,
            row_layout: Default::default(),
            snapshot: Default::default(),
            pr_routing: Vec::new(),
        }
    }
}

pub(crate) struct Prefs {
    path: PathBuf,
    current: ShellPrefs,
}

impl Global for Prefs {}

/// Reads the preferences; a missing or unreadable file means defaults.
pub fn init(data_dir: &Path, cx: &mut App) {
    let _ = DATA_DIR.set(data_dir.to_owned());
    let path = data_dir.join(FILE_NAME);
    let current = read(&path);
    cx.set_global(Prefs { path, current });
}

/// The data folder, once `init` ran: for what is kept beside the
/// preferences without an `App` at hand (the spell checker's dictionaries).
static DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn data_dir_hint() -> Option<PathBuf> {
    DATA_DIR.get().cloned()
}

pub fn get(cx: &App) -> &ShellPrefs {
    static DEFAULT: std::sync::OnceLock<ShellPrefs> = std::sync::OnceLock::new();
    match cx.try_global::<Prefs>() {
        Some(prefs) => &prefs.current,
        None => DEFAULT.get_or_init(ShellPrefs::default),
    }
}

/// Changes the preferences and saves them if anything changed.
pub fn update(cx: &mut App, edit: impl FnOnce(&mut ShellPrefs)) {
    let Some(prefs) = cx.try_global::<Prefs>() else { return };
    let mut next = prefs.current.clone();
    edit(&mut next);
    if next == prefs.current {
        return;
    }
    let path = prefs.path.clone();
    cx.global_mut::<Prefs>().current = next.clone();
    // Small and rare: written on the spot, off the UI thread.
    cx.background_spawn(async move {
        if let Err(err) = write(&path, &next) {
            log::warn!("couldn’t save {}: {err}", path.display());
        }
    })
    .detach();
    cx.refresh_windows();
}

/// Reads the preferences before the application exists (the display
/// server is chosen before it starts).
#[cfg(target_os = "linux")]
pub fn read_from(data_dir: &Path) -> ShellPrefs {
    read(&data_dir.join(FILE_NAME))
}

fn read(path: &Path) -> ShellPrefs {
    std::fs::read_to_string(path).ok().and_then(|text| sonic_rs::from_str(&text).ok()).unwrap_or_default()
}

/// Writes the preferences now, on this thread, for when the process is
/// about to end (a quit, a restart that reads them at once) and a
/// background save could be cut off.
pub fn save_now(cx: &App) {
    let Some(prefs) = cx.try_global::<Prefs>() else { return };
    // Its own temporary file: a background save may be writing the other.
    if let Err(err) = write_via(&prefs.path, &prefs.current, "now.tmp") {
        log::warn!("couldn’t save {}: {err}", prefs.path.display());
    }
}

fn write(path: &Path, prefs: &ShellPrefs) -> std::io::Result<()> {
    write_via(path, prefs, "tmp")
}

fn write_via(path: &Path, prefs: &ShellPrefs, tmp_extension: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = sonic_rs::to_string_pretty(prefs).map_err(std::io::Error::other)?;
    let tmp = path.with_extension(tmp_extension);
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::{ShellPrefs, read, write};

    #[test]
    fn prefs_round_trip_and_tolerate_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shell.json");
        assert_eq!(read(&path), ShellPrefs::default());
        let prefs = ShellPrefs {
            sounds: false,
            group_by_project: true,
            toggled_sections: vec!["Settled".into()],
            editor: "zed".into(),
            display_server: crate::display::DisplayServer::X11,
            window: Some(super::WindowPlace { x: 10., y: 20., width: 900., height: 700., maximized: true, fullscreen: false, positioned: true }),
            confirm_quit: false,
            favourite_models: vec![super::FavouriteModel { instance: "claude".into(), model: "opus".into() }],
            fonts: super::FontPrefs { interface: "Inter".into(), code: String::new(), terminal: "Iosevka".into() },
            pinned_projects: vec![42, 7],
            tool_calls: super::ToolVisibility::Zen,
            visits: vec![(3, 1_700_000_000_000)],
            ..ShellPrefs::default()
        };
        write(&path, &prefs).unwrap();
        assert_eq!(read(&path), prefs);
        // A file from an older build with fewer fields keeps the rest at defaults.
        std::fs::write(&path, r#"{"sounds": false}"#).unwrap();
        assert_eq!(read(&path), ShellPrefs { sounds: false, ..ShellPrefs::default() });
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(read(&path), ShellPrefs::default());
    }

    #[test]
    fn visits_keep_the_newest_per_thread_up_to_the_cap() {
        let mut prefs = ShellPrefs::default();
        prefs.set_visit(1, 10);
        prefs.set_visit(2, 20);
        prefs.set_visit(1, 30);
        assert_eq!(prefs.visit(1), Some(30));
        assert_eq!(prefs.visits, vec![(2, 20), (1, 30)], "a new visit moves the thread last");
        for t in 100..100 + super::MAX_VISITS as u64 {
            prefs.set_visit(t, t);
        }
        assert_eq!(prefs.visits.len(), super::MAX_VISITS);
        assert_eq!(prefs.visit(2), None, "the oldest go first");
    }

    #[test]
    fn the_sidebar_width_is_kept_in_range() {
        let width = |w| ShellPrefs { sidebar_width: w, ..ShellPrefs::default() }.sidebar_width();
        assert_eq!(width(None), super::SIDEBAR_WIDTH);
        assert_eq!(width(Some(300.)), 300.);
        assert_eq!(width(Some(5000.)), super::SIDEBAR_MAX);
        assert_eq!(width(Some(10.)), super::SIDEBAR_MIN);
        assert_eq!(width(Some(f32::NAN)), super::SIDEBAR_WIDTH);
    }

    #[test]
    fn pinned_projects_sort_first_in_the_order_pinned() {
        let mut prefs = ShellPrefs::default();
        prefs.set_pinned(5, true);
        prefs.set_pinned(2, true);
        prefs.set_pinned(5, true);
        assert_eq!(prefs.pinned_projects, vec![2, 5], "pinning again moves it last");
        let mut ids = vec![1, 2, 3, 5];
        ids.sort_by_key(|id| prefs.pin_rank(*id));
        assert_eq!(ids, vec![2, 5, 1, 3], "the rest keep their order");
        prefs.set_pinned(2, false);
        assert!(!prefs.is_pinned(2) && prefs.is_pinned(5));
    }
}
