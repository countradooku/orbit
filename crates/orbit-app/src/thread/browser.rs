//! The thread's preview browser: a web page beside the conversation, for
//! the dev server the agent runs.
//!
//! * One [`BrowserView`] per thread, created the first time the panel opens;
//!   no browser process exists before that.
//! * A hidden page (panel closed, or another thread on screen) is hidden at
//!   once and released after [`SUSPEND_AFTER`]; the address is kept and the
//!   page loads again when the panel shows.
//! * Addresses the agent's replies, its commands and the thread's terminal
//!   print (`localhost:5173`, `http://127.0.0.1:8000`) are offered: in the
//!   header as "Open preview", and on the empty page. A worktree's reserved
//!   port is offered too.
//! * On another computer's thread, `localhost` addresses open through that
//!   host's tunnel ([`loopback_route`]): its port is forwarded here over the
//!   host's connection the first time, under the same number when it is
//!   free (Settings › Hosts › Ports lists and stops forwards).
//! * The address and whether the panel was open are remembered per thread
//!   for the session, so a thread opens the way it was left.
//! * The engine (Settings › General › Preview, [`PreviewEngine`]): on Linux
//!   the installed Chrome by default, on Wayland and X11 alike, WebKitGTK
//!   (X11 only) without it; macOS and Windows keep their system web view
//!   unless Chrome is chosen. A per-computer choice ([`ShellPrefs`]).
//! * With Chrome, an element picked in the page or a screenshot of it
//!   becomes composer context ([`capture_chip`]).
//!
//! [`ShellPrefs`]: crate::prefs::ShellPrefs

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use gpui_kit::*;
use orbit_browser::{
    Appearance, Capture, DEVICES, EnginePreference, PageDefaults, SearchEngine, Url, Viewport, detect_urls, port_url,
};
use orbit_proto::*;
use serde::{Deserialize, Serialize};

use crate::composer::ContextChip;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};

/// A hidden page is released (and its browser process with it) after this.
pub const SUSPEND_AFTER: Duration = Duration::from_secs(5 * 60);

/// Addresses offered at most.
const MAX_SUGGESTIONS: usize = 4;

/// A running step's output is searched only in its last bytes: a dev server
/// prints its address when it starts, and a token must not rescan 64 KiB.
const STREAMING_TAIL: usize = 2048;

/// The browser of each thread, as it was last left (this session only).
#[derive(Default)]
struct Remembered(HashMap<ThreadId, Memory>);

impl Global for Remembered {}

/// What is kept of a thread's browser when its view goes away.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Memory {
    /// The address of the tab shown.
    pub url: Option<Url>,
    pub open: bool,
    /// Every tab's address (blank tabs as `None`), and which one shows.
    pub tabs: Vec<Option<Url>>,
    pub active: usize,
}

impl Memory {
    /// The tabs to reopen: those with an address, the one shown kept shown.
    /// A memory from before tabs reopens its one address.
    pub fn tab_urls(&self) -> Vec<Url> {
        if self.tabs.is_empty() {
            return self.url.iter().cloned().collect();
        }
        self.tabs.iter().flatten().cloned().collect()
    }

    /// Which of [`Self::tab_urls`] shows: blank tabs before it don't count.
    pub fn active_tab(&self) -> usize {
        self.tabs.iter().take(self.active).filter(|t| t.is_some()).count()
    }
}

pub fn remembered(thread: ThreadId, cx: &App) -> Memory {
    cx.try_global::<Remembered>().and_then(|r| r.0.get(&thread)).cloned().unwrap_or_default()
}

pub fn remember(thread: ThreadId, memory: Memory, cx: &mut App) {
    cx.default_global::<Remembered>().0.insert(thread, memory);
}

/// What renders the preview's pages, as chosen on this computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreviewEngine {
    /// Chrome on Linux when it is installed; the system web view otherwise.
    #[default]
    Automatic,
    /// The Chromium browser installed on the computer.
    Chrome,
    /// WebView2, WKWebView or WebKitGTK.
    System,
}

impl PreviewEngine {
    pub const ALL: [Self; 3] = [Self::Automatic, Self::Chrome, Self::System];

    pub fn key(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Chrome => "chrome",
            Self::System => "system",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Chrome => "Chrome",
            Self::System => "System web view",
        }
    }

    fn preference(self) -> EnginePreference {
        match self {
            Self::Automatic => EnginePreference::Automatic,
            Self::Chrome => EnginePreference::Chrome,
            Self::System => EnginePreference::SystemWebView,
        }
    }
}

/// The folder in the data folder where Chrome keeps the preview's cookies,
/// storage and cache: never the user's own Chrome profile.
pub const CHROME_PROFILE: &str = orbit_browser::DEFAULT_PROFILE_FOLDER;

/// Tells the preview which engine to use and what new pages start with;
/// call once the preferences are read.
pub fn configure_engine(data_dir: &Path, cx: &mut App) {
    let engine = crate::prefs::get(cx).preview_engine;
    cx.set_global(DataDir(data_dir.to_owned()));
    let profile = profile_folder(&crate::prefs::get(cx).preview.profile);
    orbit_browser::configure(engine.preference(), data_dir.join(profile), cx);
    let defaults = crate::prefs::get(cx).preview.defaults();
    orbit_browser::set_page_defaults(defaults, cx);
}

/// Orbit's data folder, for the profile setting.
struct DataDir(std::path::PathBuf);

impl Global for DataDir {}

/// The folder (in the data folder) of the profile named `name`: the
/// default one for an empty name.
pub fn profile_folder(name: &str) -> String {
    let slug: String = name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() { CHROME_PROFILE.to_owned() } else { format!("{CHROME_PROFILE}-{slug}") }
}

/// Profile, cookies from your browser, and passkeys (Chrome).
fn profile_items() -> Vec<SettingItem> {
    let profile = SettingField::input(
        |cx| SharedString::from(crate::prefs::get(cx).preview.profile.clone()),
        |text: SharedString, cx| {
            let name = text.trim().to_owned();
            crate::prefs::update(cx, |p| p.preview.profile = name.clone());
            if let Some(dir) = cx.try_global::<DataDir>().map(|d| d.0.clone()) {
                orbit_browser::set_profile(dir.join(profile_folder(&name)), cx);
            }
        },
    );
    let import = SettingItem::render(|_, _, _| {
        let sources = orbit_browser::cookie_sources();
        gpui_kit::component::h_flex().gap_2().flex_wrap().children(sources.into_iter().map(|(name, dir)| {
            gpui_kit::component::button::Button::new(SharedString::from(format!("preview-import-{name}")))
                .label(format!("From {name}"))
                .on_click(move |_, window, cx| {
                    use gpui_kit::component::WindowExt as _;
                    use gpui_kit::component::notification::Notification;
                    window.push_notification(Notification::info(format!("Importing {name}’s cookies…")), cx);
                    let task = orbit_browser::import_cookies(dir.clone(), cx);
                    let handle = window.window_handle();
                    cx.spawn(async move |cx| {
                        let note = match task.await {
                            Ok(0) => Notification::warning(format!("{name} had no cookies Orbit could read.")),
                            Ok(n) => Notification::success(format!("Imported {n} cookies from {name} into the preview.")),
                            Err(err) => Notification::error(format!("Couldn’t import {name}’s cookies: {err:#}")),
                        };
                        let _ = handle.update(cx, |_, window, cx| window.push_notification(note, cx));
                    })
                    .detach();
                })
        }))
    })
    .titled("Import cookies")
    .description(
        "Signs the preview in where your browser is: its cookies are copied into the preview’s profile. Your browser decrypts them itself (macOS asks once for its keychain item); nothing leaves this computer. Chrome engine on macOS and Linux; on Windows the next preview page sets them.",
    )
    .keywords(["browser", "preview", "cookies", "import", "sign in", "login"]);
    vec![
        SettingItem::new("Profile", profile)
            .description("Empty for the default profile, or a name: each profile keeps its own cookies, storage and passkeys. Pages opened after a change use it. Passkeys a site makes in the preview are kept in its profile (Chrome); on Windows they go to Windows Hello.")
            .keywords(["browser", "preview", "profile", "passkey", "webauthn"]),
        import,
    ]
}

/// Settings › General › Preview beyond the engine: the search engine and
/// what new pages start with. Kept per computer, like the engine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewPrefs {
    /// [`SearchEngine::key`].
    pub search: String,
    /// The custom engine's address, with `%s` for the query.
    pub custom_search: String,
    pub zoom: f32,
    /// [`Appearance::key`].
    pub appearance: String,
    /// [`Viewport::key`] and whether it is turned.
    pub viewport: String,
    pub landscape: bool,
    /// The freeform viewport's size, as `1024x768`.
    pub freeform: String,
    /// Addresses opened in the preview lately, newest first (at most
    /// [`MAX_HISTORY`]), offered on its empty page.
    pub history: Vec<String>,
    /// Whether a thread's open preview plays on in a corner of the window
    /// (the mini player) while another view is on screen.
    pub mini_player: bool,
    /// The preview's browser profile (Chrome): empty for the default one,
    /// else a name with a profile folder of its own.
    pub profile: String,
}

impl Default for PreviewPrefs {
    fn default() -> Self {
        Self {
            search: SearchEngine::default().key().to_owned(),
            custom_search: String::new(),
            zoom: 1.,
            appearance: Appearance::System.key().to_owned(),
            viewport: Viewport::Fill.key().to_owned(),
            landscape: false,
            freeform: DEFAULT_FREEFORM.to_owned(),
            history: Vec::new(),
            mini_player: true,
            profile: String::new(),
        }
    }
}

impl PreviewPrefs {
    /// What new pages start with; anything unreadable is the default, and a
    /// custom engine without a usable address searches with the default one.
    pub fn defaults(&self) -> PageDefaults {
        let search = SearchEngine::from_key(&self.search, &self.custom_search)
            .filter(SearchEngine::is_valid)
            .unwrap_or_default();
        let zoom = if orbit_browser::ZOOM_STEPS.contains(&self.zoom) { self.zoom } else { 1. };
        PageDefaults {
            search,
            zoom,
            appearance: Appearance::from_key(&self.appearance).unwrap_or_default(),
            viewport: match self.viewport.as_str() {
                "custom" => {
                    let (width, height) = parse_size(&self.freeform).unwrap_or((1024, 768));
                    Viewport::custom(width, height)
                }
                key => Viewport::from_key(key, self.landscape),
            },
        }
    }
}

/// Addresses the preview remembers having opened.
pub const MAX_HISTORY: usize = 20;

impl PreviewPrefs {
    /// The remembered addresses, newest first.
    pub fn recent(&self) -> Vec<Url> {
        self.history.iter().filter_map(|u| Url::parse(u).ok()).collect()
    }

    /// Puts `url` first in the history (once), keeping [`MAX_HISTORY`].
    /// Only web pages are kept: not `about:`, data or developer tools pages.
    /// Returns whether the history changed.
    pub fn record(&mut self, url: &Url) -> bool {
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        let text = url.to_string();
        if self.history.first() == Some(&text) {
            return false;
        }
        self.history.retain(|u| u != &text);
        self.history.insert(0, text);
        self.history.truncate(MAX_HISTORY);
        true
    }

    /// Removes `url` from the history.
    pub fn forget(&mut self, url: &Url) {
        let text = url.to_string();
        self.history.retain(|u| u != &text);
    }
}

/// Remembers that the preview opened `url`; returns the new history when it changed.
pub fn record_visit(url: &Url, cx: &mut App) -> Option<Vec<Url>> {
    let mut changed = false;
    crate::prefs::update(cx, |p| changed = p.preview.record(url));
    changed.then(|| crate::prefs::get(cx).preview.recent())
}

/// Removes `url` from the preview's history; returns the new history.
pub fn forget_visit(url: &Url, cx: &mut App) -> Vec<Url> {
    crate::prefs::update(cx, |p| p.preview.forget(url));
    crate::prefs::get(cx).preview.recent()
}

/// The freeform viewport new pages get until one is typed.
const DEFAULT_FREEFORM: &str = "1024x768";

/// `1024x768` (or `1024×768`, `1024 x 768`) as a width and a height.
pub fn parse_size(text: &str) -> Option<(u32, u32)> {
    let text = text.trim().to_lowercase().replace('×', "x");
    let (width, height) = text.split_once('x')?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
}

/// Saves a change to the preview's preferences and applies it to new pages.
fn update_preview(cx: &mut App, edit: impl FnOnce(&mut PreviewPrefs)) {
    crate::prefs::update(cx, |p| edit(&mut p.preview));
    let defaults = crate::prefs::get(cx).preview.defaults();
    orbit_browser::set_page_defaults(defaults, cx);
}

/// Settings › General › Preview: the engine, where there is a choice
/// (Windows' system web view is Chromium already), the search engine and
/// what new pages start with.
pub fn settings_groups() -> Vec<SettingGroup> {
    let group = SettingGroup::new().title("Preview");
    let group = match engine_item() {
        Some(item) => group.item(item),
        None => group,
    };
    let group = if cfg!(target_os = "macos") { group.item(default_browser_item()) } else { group };
    let group = if cfg!(unix) { group.items(profile_items()) } else { group };
    vec![group.items(page_items())]
}

/// The search engine, the custom one's address, and new pages' zoom,
/// appearance and viewport.
fn page_items() -> Vec<SettingItem> {
    let mut engines: Vec<(SharedString, SharedString)> = SearchEngine::BUILT_IN
        .iter()
        .map(|e| (SharedString::from(e.key()), SharedString::from(e.label())))
        .collect();
    engines.push(("custom".into(), "Custom…".into()));
    let search = SettingField::dropdown(
        engines,
        |cx| SharedString::from(crate::prefs::get(cx).preview.search.clone()),
        |picked: SharedString, cx| update_preview(cx, |p| p.search = picked.to_string()),
    )
    .default_value(SharedString::from(SearchEngine::default().key()));
    let custom = SettingField::input(
        |cx| SharedString::from(crate::prefs::get(cx).preview.custom_search.clone()),
        |text: SharedString, cx| update_preview(cx, |p| p.custom_search = text.trim().to_owned()),
    );
    let zooms = orbit_browser::ZOOM_STEPS
        .iter()
        .map(|&z| (SharedString::from(zoom_key(z)), SharedString::from(orbit_browser::zoom_label(z))))
        .collect();
    let zoom = SettingField::dropdown(
        zooms,
        |cx| SharedString::from(zoom_key(crate::prefs::get(cx).preview.zoom)),
        |picked: SharedString, cx| {
            if let Ok(zoom) = picked.parse::<f32>() {
                update_preview(cx, |p| p.zoom = zoom);
            }
        },
    )
    .default_value(SharedString::from(zoom_key(1.)));
    let appearances = Appearance::ALL.iter().map(|a| (SharedString::from(a.key()), SharedString::from(a.label()))).collect();
    let appearance = SettingField::dropdown(
        appearances,
        |cx| SharedString::from(crate::prefs::get(cx).preview.appearance.clone()),
        |picked: SharedString, cx| update_preview(cx, |p| p.appearance = picked.to_string()),
    )
    .default_value(SharedString::from(Appearance::System.key()));
    let mut viewports: Vec<(SharedString, SharedString)> = vec![("fill".into(), "Fill the panel".into())];
    viewports.extend(
        DEVICES.iter().map(|d| (SharedString::from(d.key), SharedString::from(format!("{} · {}×{}", d.label, d.width, d.height)))),
    );
    viewports.push(("custom".into(), "Freeform".into()));
    let freeform = SettingField::input(
        |cx| SharedString::from(crate::prefs::get(cx).preview.freeform.clone()),
        |text: SharedString, cx| {
            if let Some((width, height)) = parse_size(&text) {
                let Some((width, height)) = Viewport::custom(width, height).size() else { return };
                update_preview(cx, |p| p.freeform = format!("{width}x{height}"));
            }
        },
    );
    let viewport = SettingField::dropdown(
        viewports,
        |cx| SharedString::from(crate::prefs::get(cx).preview.viewport.clone()),
        |picked: SharedString, cx| update_preview(cx, |p| p.viewport = picked.to_string()),
    )
    .default_value(SharedString::from(Viewport::Fill.key()));
    vec![
        SettingItem::new("Search engine", search)
            .description("What the address field searches with when the text isn’t an address or a port.")
            .keywords(["browser", "preview", "search", "google", "duckduckgo", "address bar"]),
        SettingItem::new("Custom search address", custom)
            .description("Used when the search engine is Custom: a web address with %s where the words go, such as https://search.example/?q=%s.")
            .keywords(["browser", "preview", "search", "custom"]),
        SettingItem::new("Page zoom", zoom)
            .description("The zoom new preview pages open at. Each page’s menu changes its own.")
            .keywords(["browser", "preview", "zoom"]),
        SettingItem::new("Page appearance", appearance)
            .description("The colour scheme pages are told the system uses (prefers-color-scheme). Needs the Chrome engine.")
            .keywords(["browser", "preview", "dark", "light", "color scheme", "colour scheme"]),
        SettingItem::new("Viewport", viewport)
            .description("The screen new preview pages are laid out for: the panel, a phone, tablet or laptop, or a freeform size you drag by the page’s edges.")
            .keywords(["browser", "preview", "device", "mobile", "phone", "tablet", "responsive", "freeform"]),
        SettingItem::new(
            "Mini player",
            SettingField::switch(
                |cx| crate::prefs::get(cx).preview.mini_player,
                |on: bool, cx| crate::prefs::update(cx, |p| p.preview.mini_player = on),
            ),
        )
        .description("When you leave a thread with its preview open, the page plays on in a corner of the window, with Back to the thread.")
        .keywords(["browser", "preview", "mini player", "picture in picture", "floating"]),
        SettingItem::new("Freeform size", freeform)
            .description("The size a freeform viewport starts at, in CSS pixels, such as 1024x768 (200 to 4096 on each side).")
            .keywords(["browser", "preview", "freeform", "viewport", "size", "custom"]),
    ]
}

/// The bundle id the default-browser setting names.
const BUNDLE_ID: &str = "dev.orbit.Orbit";

/// macOS: make Orbit the default web browser (the system asks to confirm),
/// so links from other apps and local HTML files open in the preview.
fn default_browser_item() -> SettingItem {
    SettingItem::render(|_, _, _| {
        let current = default_browser();
        let is_orbit = current.as_deref() == Some(BUNDLE_ID);
        use gpui_kit::component::Disableable as _;
        gpui_kit::component::button::Button::new("preview-default-browser")
            .label(if is_orbit { "Orbit is the default browser" } else { "Make Orbit the default browser" })
            .disabled(is_orbit)
            .on_click(|_, window, cx| {
                use gpui_kit::component::WindowExt as _;
                let note = match set_default_browser() {
                    Ok(()) => gpui_kit::component::notification::Notification::info(
                        "macOS asks you to confirm. Change it back in System Settings › Desktop & Dock › Default web browser.",
                    ),
                    Err(err) => crate::notify::error(err).title("Couldn’t change the default browser"),
                };
                window.push_notification(note, cx);
            })
    })
    .titled("Default web browser")
    .description(
        "Links from other apps and local HTML files open in the open thread’s preview, as a new tab (or in a preview window when no thread is open).",
    )
    .keywords(["default browser", "links", "http", "html", "preview"])
}

/// JavaScript for Automation reading or setting the handler of `http` and `https`.
const DEFAULT_BROWSER_GET: &str =
    "ObjC.import('CoreServices'); const r = $.LSCopyDefaultHandlerForURLScheme($('http')); r ? ObjC.castRefToObject(r).js : ''";
const DEFAULT_BROWSER_SET: &str = "ObjC.import('CoreServices'); \
     [$.LSSetDefaultHandlerForURLScheme($('http'), $('BUNDLE')), $.LSSetDefaultHandlerForURLScheme($('https'), $('BUNDLE'))].join(',')";

/// The bundle id of the default web browser (macOS), asked at most every
/// few seconds (settings render often).
fn default_browser() -> Option<String> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static ASKED: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, id)) = asked.as_ref()
        && at.elapsed() < Duration::from_secs(5)
    {
        return id.clone();
    }
    let id = ask_default_browser();
    *asked = Some((Instant::now(), id.clone()));
    id
}

fn ask_default_browser() -> Option<String> {
    let out = std::process::Command::new("osascript").args(["-l", "JavaScript", "-e", DEFAULT_BROWSER_GET]).output().ok()?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!id.is_empty()).then(|| if id.eq_ignore_ascii_case(BUNDLE_ID) { BUNDLE_ID.to_owned() } else { id })
}

/// Asks macOS to make Orbit the handler of web links.
fn set_default_browser() -> Result<(), String> {
    let script = DEFAULT_BROWSER_SET.replace("BUNDLE", BUNDLE_ID);
    let out = std::process::Command::new("osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .output()
        .map_err(|e| e.to_string())?;
    let codes = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if out.status.success() && codes.split(',').all(|c| c.trim() == "0") {
        Ok(())
    } else {
        Err(format!("macOS didn’t make Orbit the default browser ({codes}). Run Orbit from its app bundle and try again."))
    }
}

/// A zoom as a settings key (`1.25`).
fn zoom_key(zoom: f32) -> String {
    format!("{zoom}")
}

/// The engine picker, where there is a choice (not on Windows).
fn engine_item() -> Option<SettingItem> {
    if cfg!(windows) {
        return None;
    }
    let offered: Vec<_> = PreviewEngine::ALL.into_iter().filter(|e| e.preference().is_offered()).collect();
    let items = offered.iter().map(|e| (SharedString::from(e.key()), SharedString::from(e.label()))).collect();
    let field = SettingField::dropdown(
        items,
        |cx| SharedString::from(crate::prefs::get(cx).preview_engine.key()),
        |picked: SharedString, cx| {
            let Some(engine) = PreviewEngine::from_key(&picked) else { return };
            crate::prefs::update(cx, |p| p.preview_engine = engine);
            orbit_browser::set_preference(engine.preference(), cx);
        },
    )
    .default_value(SharedString::from(PreviewEngine::default().key()));
    Some(
        SettingItem::new("Preview engine", field)
            .description(engine_description())
            .keywords(["browser", "preview", "chrome", "chromium", "webkit", "web view", "engine", "wayland"]),
    )
}

/// What each choice does here, and what is installed.
fn engine_description() -> String {
    let system = if cfg!(target_os = "macos") {
        "Safari’s WebKit"
    } else if cfg!(windows) {
        "Edge WebView2"
    } else {
        "WebKitGTK (X11 only)"
    };
    let automatic = if cfg!(target_os = "linux") {
        format!("Automatic uses Chrome when it is installed, otherwise {system}.")
    } else {
        format!("Automatic uses {system}.")
    };
    let found = match orbit_browser::chrome_browser() {
        Some((name, path)) => format!(" Found {name} at {}.", path.display()),
        None => " No Chrome, Chromium, Brave or Edge is installed.".to_owned(),
    };
    format!("{automatic}{found} Picking elements and screenshots need Chrome. Open pages switch when reloaded.")
}

/// How a remote host's thread opens loopback addresses: through that
/// host's tunnel, forwarded here on first use (see `orbit_net::forward`).
pub fn loopback_route(forwards: std::sync::Arc<orbit_net::Forwards>) -> orbit_browser::LoopbackRoute {
    std::rc::Rc::new(move |url: &Url| forwards.route_url(url.as_str()).and_then(|routed| Url::parse(&routed).ok()))
}

/// A picked element or a screenshot from the preview, as composer context.
pub fn capture_chip(capture: &Capture) -> ContextChip {
    match capture {
        Capture::Element(element) => ContextChip::PageElement {
            url: element.url().map(Url::to_string),
            selector: element.selector().to_owned(),
            text: element.text().to_owned(),
            html: element.html().to_owned(),
            crop: element.crop().cloned(),
        },
        Capture::Screenshot(shot) => {
            ContextChip::PageScreenshot { url: shot.url().map(Url::to_string), png: shot.png().into() }
        }
        Capture::Annotation(annotation) => ContextChip::PageAnnotation {
            url: annotation.url().map(Url::to_string),
            png: annotation.png().into(),
            note: annotation.note().to_owned(),
        },
        Capture::Recording(recording) => {
            ContextChip::PageRecording { url: recording.url().map(Url::to_string), gif: recording.gif().into() }
        }
    }
}

/// Debug builds (`ORBIT_DEBUG_THREAD` `pick:x,y` / `pick-click:x,y`): once
/// the page has loaded, starts picking an element, moves the pointer to
/// `x,y` (window pixels) and, for `pick-click`, clicks there, for
/// screenshots that don't depend on how long the page takes.
pub fn debug_pick(browser: Entity<orbit_browser::BrowserView>, at: Point<Pixels>, click: bool, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            debug_until_ready(&browser, cx).await;
            let _ = cx.update(|window, cx| {
                browser.update(cx, |b, cx| b.set_capture_mode(orbit_browser::CaptureMode::Element, window, cx));
            });
            cx.background_executor().timer(Duration::from_millis(300)).await;
            for dx in [-40., -20., 0.] {
                let position = point(at.x + px(dx), at.y);
                let _ = cx.update(|window, cx| {
                    let event = MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() };
                    window.dispatch_event(PlatformInput::MouseMove(event), cx);
                });
                cx.background_executor().timer(Duration::from_millis(150)).await;
            }
            if click {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                let _ = cx.update(|window, cx| {
                    let modifiers = Modifiers::default();
                    let down = MouseDownEvent { button: MouseButton::Left, position: at, modifiers, click_count: 1, first_mouse: false };
                    window.dispatch_event(PlatformInput::MouseDown(down), cx);
                    let up = MouseUpEvent { button: MouseButton::Left, position: at, modifiers, click_count: 1 };
                    window.dispatch_event(PlatformInput::MouseUp(up), cx);
                });
            }
        })
        .detach();
}

/// Debug builds (`ORBIT_DEBUG_THREAD` `screenshot`): once the page has
/// loaded, captures it for the composer.
pub fn debug_screenshot(browser: Entity<orbit_browser::BrowserView>, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            debug_until_ready(&browser, cx).await;
            let _ = cx.update(|_, cx| browser.update(cx, |b, cx| b.capture_view(cx)));
        })
        .detach();
}

/// Waits until the page has loaded and shown its first frames (a minute at most).
async fn debug_until_ready(browser: &Entity<orbit_browser::BrowserView>, cx: &mut AsyncWindowContext) {
    for _ in 0..240 {
        cx.background_executor().timer(Duration::from_millis(250)).await;
        if cx.update(|_, cx| browser.read(cx).is_page_ready()).unwrap_or(false) {
            break;
        }
    }
    cx.background_executor().timer(Duration::from_millis(800)).await;
}

/// How often the preview looks for local servers while it offers them.
pub const SERVERS_EVERY: Duration = Duration::from_secs(3);

/// The local servers the preview's empty page offers, as `thread` sees
/// them: who runs each (`title` names another thread), and Stop for those
/// Orbit started.
pub fn server_offers(
    servers: &[LocalServer],
    thread: ThreadId,
    title: impl Fn(ThreadId) -> Option<String>,
) -> Vec<orbit_browser::ServerOffer> {
    servers
        .iter()
        // Orbit's own, and others only when a dev-server runtime runs them:
        // the system and other apps listen on many ports too.
        .filter(|server| server.orbit || server.thread.is_some() || is_dev_runtime(&server.process))
        .take(MAX_SERVERS)
        .filter_map(|server| {
            let url = Url::parse(&format!("http://localhost:{}/", server.port)).ok()?;
            let owner = match server.thread {
                Some(t) if t == thread => "this thread".to_owned(),
                Some(t) => title(t).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "another thread".to_owned()),
                None if server.orbit => "started by Orbit".to_owned(),
                None => String::new(),
            };
            let detail = match (server.process.is_empty(), owner.is_empty()) {
                (false, false) => format!("{} · {owner}", server.process),
                (false, true) => server.process.clone(),
                (true, false) => owner,
                (true, true) => format!("process {}", server.pid),
            };
            Some(orbit_browser::ServerOffer::new(url, detail).stoppable(server.orbit))
        })
        .collect()
}

/// Local servers offered at most.
const MAX_SERVERS: usize = 6;

/// Whether a process name is a runtime dev servers run on (`node`,
/// `python3`, `bun`…), for servers Orbit did not start.
fn is_dev_runtime(process: &str) -> bool {
    let name = process.to_ascii_lowercase();
    let name = name.trim_end_matches(".exe");
    ["node", "bun", "deno", "python", "ruby", "php", "uvicorn", "gunicorn", "hugo", "caddy", "vite", "next-server"]
        .iter()
        .any(|runtime| name.starts_with(runtime))
}

/// Dev-server addresses seen in a thread, newest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Suggestions {
    urls: Vec<Url>,
}

impl Suggestions {
    /// Adds addresses found in newer output. Returns whether anything
    /// changed.
    pub fn add(&mut self, found: impl IntoIterator<Item = Url>) -> bool {
        let before = self.urls.clone();
        for url in found {
            self.urls.retain(|u| *u != url);
            self.urls.insert(0, url);
        }
        self.urls.truncate(MAX_SUGGESTIONS);
        self.urls != before
    }

    /// The address seen last, if any.
    pub fn latest(&self) -> Option<&Url> {
        self.urls.first()
    }

    /// What the empty page offers: what was seen, then the worktree's
    /// reserved port when nothing was seen on it.
    pub fn offered(&self, port_base: Option<u16>) -> Vec<Url> {
        let mut urls = self.urls.clone();
        if let Some(url) = port_base.and_then(|port| port_url([("PORT", port.to_string())]))
            && !urls.iter().any(|u| u.port() == url.port())
        {
            urls.push(url);
        }
        urls
    }
}

/// Addresses an item shows: a finished reply or step in full, a running
/// step by the end of its output. Replies still streaming are read when
/// they finish.
pub fn item_urls(item: &Item) -> Vec<Url> {
    let streaming = item.status == ItemStatus::Streaming;
    match &item.body {
        ItemBody::Assistant { text } if !streaming => detect_urls(text),
        ItemBody::Tool(call) if call.kind == ToolKind::Command => {
            let output = call.output.as_str();
            if streaming && output.len() > STREAMING_TAIL {
                let mut start = output.len() - STREAMING_TAIL;
                while !output.is_char_boundary(start) {
                    start += 1;
                }
                detect_urls(&output[start..])
            } else {
                detect_urls(output)
            }
        }
        _ => Vec::new(),
    }
}

/// Finds addresses in terminal output that arrives in chunks. Text after
/// the last whitespace waits for the next chunk, so an address split
/// between two reads whole (not `localhost:80` from `localhost:80|80`);
/// each address is reported once.
#[derive(Default)]
pub struct OutputScanner {
    pending: Vec<u8>,
    seen: Vec<Url>,
}

impl OutputScanner {
    /// An unfinished word longer than this is read as it is.
    const MAX_PENDING: usize = 512;

    pub fn feed(&mut self, data: &[u8]) -> Vec<Url> {
        let mut bytes = std::mem::take(&mut self.pending);
        bytes.extend_from_slice(data);
        let end = match bytes.iter().rposition(|b| b.is_ascii_whitespace()) {
            Some(ix) => ix + 1,
            None if bytes.len() > Self::MAX_PENDING => bytes.len(),
            None => {
                self.pending = bytes;
                return Vec::new();
            }
        };
        self.pending = bytes[end..].to_vec();
        if self.pending.len() > Self::MAX_PENDING {
            self.pending.clear();
        }
        let text = String::from_utf8_lossy(&bytes[..end]);
        let found: Vec<Url> = detect_urls(&text).into_iter().filter(|u| !self.seen.contains(u)).collect();
        self.seen.extend(found.iter().cloned());
        found
    }
}

#[cfg(test)]
mod tests {
    use super::{OutputScanner, PreviewPrefs, Suggestions, item_urls, server_offers};

    #[test]
    fn tabs_are_remembered_by_address() {
        let a = url("http://localhost:3000/");
        let b = url("http://localhost:5173/");
        let memory = super::Memory { url: Some(b.clone()), open: true, tabs: vec![Some(a.clone()), None, Some(b.clone())], active: 2 };
        assert_eq!(memory.tab_urls(), vec![a.clone(), b.clone()]);
        assert_eq!(memory.active_tab(), 1, "the blank tab before it is gone");
        let old = super::Memory { url: Some(a.clone()), open: true, ..Default::default() };
        assert_eq!(old.tab_urls(), vec![a]);
        assert!(super::Memory::default().tab_urls().is_empty());
    }

    #[test]
    fn servers_say_who_runs_them() {
        use orbit_proto::{LocalServer, ThreadId};
        let server = |port, thread, orbit| LocalServer { port, pid: u32::from(port), process: "node".into(), thread, orbit };
        let here = ThreadId(1);
        let servers = [
            server(5173, Some(here), true),
            server(3000, Some(ThreadId(2)), true),
            server(4000, Some(ThreadId(3)), true),
            server(8080, None, true),
            server(5432, None, false),
            LocalServer { port: 7000, pid: 7, process: "ControlCenter".into(), thread: None, orbit: false },
        ];
        let title = |t: ThreadId| (t == ThreadId(2)).then(|| "Fix the login page".to_owned());
        let offers = server_offers(&servers, here, title);
        let summary: Vec<String> = offers.iter().map(|o| format!("{} {o:?}", o.url())).collect();
        assert!(summary[0].contains("localhost:5173") && summary[0].contains("node · this thread"), "{summary:?}");
        assert!(summary[1].contains("node · Fix the login page"));
        assert!(summary[2].contains("node · another thread"));
        assert!(summary[3].contains("node · started by Orbit") && summary[3].contains("stoppable: true"));
        assert!(summary[4].contains("detail: \"node\"") && summary[4].contains("stoppable: false"));
        assert_eq!(offers.len(), 5, "other apps' listeners aren't offered: {summary:?}");
    }

    #[test]
    fn preview_prefs_fall_back_to_defaults() {
        use orbit_browser::{Appearance, SearchEngine, Viewport};
        let defaults = PreviewPrefs::default().defaults();
        assert_eq!(defaults, orbit_browser::PageDefaults::default());
        let prefs = PreviewPrefs {
            search: "kagi".into(),
            zoom: 1.25,
            appearance: "dark".into(),
            viewport: "pixel-8".into(),
            landscape: true,
            ..PreviewPrefs::default()
        };
        let read = prefs.defaults();
        assert_eq!((read.search, read.zoom, read.appearance), (SearchEngine::Kagi, 1.25, Appearance::Dark));
        assert_eq!(read.viewport.size(), Some((915, 412)));
        // A custom engine without %s, a zoom that isn't a step, unknown names.
        let odd = PreviewPrefs {
            search: "custom".into(),
            custom_search: "https://s.example/".into(),
            zoom: 7.,
            appearance: "sepia".into(),
            viewport: "fridge".into(),
            ..PreviewPrefs::default()
        };
        let read = odd.defaults();
        assert_eq!((read.search, read.zoom, read.appearance, read.viewport), (SearchEngine::DuckDuckGo, 1., Appearance::System, Viewport::Fill));
        let custom = PreviewPrefs { search: "custom".into(), custom_search: "https://s.example/?q=%s".into(), ..PreviewPrefs::default() };
        assert_eq!(custom.defaults().search, SearchEngine::Custom("https://s.example/?q=%s".into()));
        // Freeform at its typed size, kept in range; an unreadable size falls back.
        let free = PreviewPrefs { viewport: "custom".into(), freeform: "1280 × 9000".into(), ..PreviewPrefs::default() };
        assert_eq!(free.defaults().viewport, Viewport::custom(1280, 4096));
        let odd = PreviewPrefs { viewport: "custom".into(), freeform: "big".into(), ..PreviewPrefs::default() };
        assert_eq!(odd.defaults().viewport, Viewport::custom(1024, 768));
        assert_eq!(super::parse_size("800x600"), Some((800, 600)));
    }

    #[test]
    fn profiles_have_folders_of_their_own() {
        assert_eq!(super::profile_folder(""), "chrome-preview");
        assert_eq!(super::profile_folder("  Work Account! "), "chrome-preview-work-account");
        assert_eq!(super::profile_folder("../.."), "chrome-preview");
    }

    #[test]
    fn the_history_keeps_web_pages_newest_first_without_repeats() {
        let mut prefs = PreviewPrefs::default();
        let url = |s: &str| orbit_browser::Url::parse(s).unwrap();
        assert!(prefs.record(&url("http://localhost:3000/")));
        assert!(prefs.record(&url("https://example.com/")));
        assert!(!prefs.record(&url("https://example.com/")), "already first");
        assert!(prefs.record(&url("http://localhost:3000/")));
        assert!(!prefs.record(&url("about:blank")));
        assert!(!prefs.record(&url("devtools://devtools/bundled/devtools_app.html")));
        assert_eq!(prefs.recent(), vec![url("http://localhost:3000/"), url("https://example.com/")]);
        for port in 0..30 {
            prefs.record(&url(&format!("http://localhost:{}/", 4000 + port)));
        }
        assert_eq!(prefs.history.len(), super::MAX_HISTORY);
        prefs.forget(&url("http://localhost:4029/"));
        assert_eq!(prefs.recent()[0], url("http://localhost:4028/"));
    }
    use orbit_proto::*;

    fn url(s: &str) -> orbit_browser::Url {
        orbit_browser::Url::parse(s).unwrap()
    }

    #[test]
    fn suggestions_put_the_newest_first_without_repeats() {
        let mut s = Suggestions::default();
        assert!(s.add([url("http://localhost:3000/")]));
        assert!(s.add([url("http://localhost:5173/")]));
        assert!(!s.add(Vec::new()));
        assert!(s.add([url("http://localhost:3000/")]), "seen again: moves to the front");
        assert_eq!(s.latest(), Some(&url("http://localhost:3000/")));
        assert_eq!(s.offered(None).len(), 2);
        // The worktree's port is offered after what was seen, unless seen.
        assert_eq!(s.offered(Some(4100)).last(), Some(&url("http://localhost:4100/")));
        assert_eq!(s.offered(Some(5173)).len(), 2);
    }

    #[test]
    fn replies_are_read_when_done_and_running_commands_by_their_tail() {
        let reply = |status| Item {
            id: ItemId(1),
            turn: 1,
            status,
            body: ItemBody::Assistant { text: "Running at http://localhost:5173/ now.".into() },
        };
        assert_eq!(item_urls(&reply(ItemStatus::Done)), vec![url("http://localhost:5173/")]);
        assert!(item_urls(&reply(ItemStatus::Streaming)).is_empty());
        let output = format!("{}\n  ➜  Local:   http://localhost:4321/\n", "x".repeat(10_000));
        let call = ToolCall {
            call_id: String::new(),
            kind: ToolKind::Command,
            name: "Bash".into(),
            title: "npm run dev".into(),
            input: String::new(),
            output,
            output_blob: None,
            exit_code: None,
            files: Vec::new(),
        };
        let step = Item { id: ItemId(2), turn: 1, status: ItemStatus::Streaming, body: ItemBody::Tool(call) };
        assert_eq!(item_urls(&step), vec![url("http://localhost:4321/")]);
    }

    #[test]
    fn terminal_addresses_split_across_chunks_are_found_once() {
        let mut scanner = OutputScanner::default();
        assert!(scanner.feed(b"ready on http://localhost:80").is_empty());
        assert_eq!(scanner.feed(b"80/ in 300ms\r\n"), vec![url("http://localhost:8080/")]);
        assert!(scanner.feed(b"GET / 200 http://localhost:8080/\r\n").is_empty(), "reported once");
    }
}
