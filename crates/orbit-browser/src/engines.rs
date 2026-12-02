//! Which engine new pages use: the choice, what is installed, and the
//! display server.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gpui_kit::{App, AppContext as _, Global};

use crate::engine::{EngineChoice, LaunchSettings};

/// The user's choice of engine (a per-computer setting).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EnginePreference {
    /// Chrome on Linux when it is installed, else the system web view.
    #[default]
    Automatic,
    /// The installed Chromium browser.
    Chrome,
    /// WebView2, WKWebView or WebKitGTK.
    SystemWebView,
}

impl EnginePreference {
    pub const ALL: [Self; 3] = [Self::Automatic, Self::Chrome, Self::SystemWebView];

    /// Whether this computer can use the choice at all: Chrome runs on Linux
    /// and macOS (Windows' system web view is Chromium already).
    pub fn is_offered(self) -> bool {
        !(self == Self::Chrome && cfg!(windows))
    }
}

/// What new pages run on, or why there is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveEngine {
    /// The installed Chromium browser, by name ("Google Chrome").
    Chrome { name: &'static str, path: PathBuf },
    /// The platform's web view.
    SystemWebView,
    /// Chrome was chosen but none is installed.
    ChromeMissing,
    /// The system web view was chosen (or is all there is) on a native
    /// Wayland window, where WebKitGTK can't embed.
    NeedsX11,
}

impl ActiveEngine {
    /// Whether a page can be shown in the window.
    pub fn embeds(&self) -> bool {
        matches!(self, Self::Chrome { .. } | Self::SystemWebView)
    }

    /// Whether this is Chrome.
    pub fn is_chrome(&self) -> bool {
        matches!(self, Self::Chrome { .. })
    }
}

#[derive(Default)]
struct Config {
    preference: EnginePreference,
    profile: Option<PathBuf>,
}

impl Global for Config {}

/// Sets the engine new pages use and the folder Chrome keeps its preview
/// profile in (cookies, storage, cache: never the user's own profile). Pages
/// already open keep their engine until they are reloaded or reopened.
pub fn configure(preference: EnginePreference, profile: PathBuf, cx: &mut App) {
    cx.set_global(Config { preference, profile: Some(profile) });
}

/// Switches the folder Chrome keeps the preview's profile in (a named
/// profile: its own cookies, storage, passkeys). Pages opened from now on use
/// it, in a browser of its own; open pages keep theirs until reopened.
pub fn set_profile(profile: PathBuf, cx: &mut App) {
    let preference = preference(cx);
    cx.set_global(Config { preference, profile: Some(profile) });
}

/// The Chromium browsers installed for this user whose cookies can be
/// imported: their name and user data folder (macOS and Linux).
pub fn cookie_sources() -> Vec<(&'static str, PathBuf)> {
    #[cfg(unix)]
    {
        crate::engine::chrome::cookies::sources()
    }
    #[cfg(not(unix))]
    {
        crate::cookie_import::windows_sources().into_iter().map(|(name, data, _)| (name, data)).collect()
    }
}

/// Copies the cookies of the browser whose user data folder is `user_data`
/// (its Default profile) into the preview's profile, so the preview is
/// signed in where that browser is. The browser decrypts its own cookies
/// (macOS asks once for its keychain item). Resolves with how many were
/// copied. Needs Chrome as the preview's engine.
pub fn import_cookies(user_data: PathBuf, cx: &App) -> gpui_kit::Task<anyhow::Result<usize>> {
    #[cfg(unix)]
    {
        let profile = cx.try_global::<Config>().and_then(|c| c.profile.clone());
        let program = installed_chrome().map(Path::to_path_buf);
        let source_program = source_program(&user_data).or_else(|| program.clone());
        cx.background_spawn(async move {
            let (Some(program), Some(profile), Some(source_program)) = (program, profile, source_program) else {
                anyhow::bail!("Importing cookies needs Chrome, Chromium, Brave or Edge installed.");
            };
            let config = crate::engine::chrome::process::LaunchConfig { program, profile, scale: 1. };
            let into = crate::engine::chrome::process::shared(&config)?;
            crate::engine::chrome::cookies::import(&source_program, &user_data, "Default", &into)
        })
    }
    // Windows: the source browser reads them on a loopback port; WebView2
    // pages of the preview's profile set them as they open.
    #[cfg(not(unix))]
    {
        let profile = cx.try_global::<Config>().and_then(|c| c.profile.clone()).unwrap_or_default();
        cx.background_spawn(async move {
            let source = crate::cookie_import::windows_sources().into_iter().find(|(_, data, _)| *data == user_data);
            let Some((_, _, program)) = source else {
                anyhow::bail!("That browser isn’t installed for this user.");
            };
            let cookies = crate::cookie_import::read_over_port(&program, &user_data, "Default", &[])?;
            let count = cookies.len();
            add_pending_cookies(&profile, cookies);
            Ok(count)
        })
    }
}

/// Cookies imported for a profile that WebView2 pages of that profile set
/// when they are created (WebView2 keeps them in the profile from then on).
type PendingCookies = Vec<(PathBuf, Vec<serde_json::Value>)>;

fn pending_cookies() -> &'static std::sync::Mutex<PendingCookies> {
    static PENDING: OnceLock<std::sync::Mutex<PendingCookies>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

/// Keeps `cookies` for the next page of `profile`.
#[cfg_attr(unix, allow(dead_code))]
pub(crate) fn add_pending_cookies(profile: &Path, cookies: Vec<serde_json::Value>) {
    if cookies.is_empty() {
        return;
    }
    let mut pending = pending_cookies().lock().unwrap_or_else(|e| e.into_inner());
    match pending.iter_mut().find(|(p, _)| p == profile) {
        Some((_, list)) => list.extend(cookies),
        None => pending.push((profile.to_owned(), cookies)),
    }
}

/// The cookies waiting for a page of `profile`, taken.
#[cfg_attr(unix, allow(dead_code))]
pub(crate) fn take_pending_cookies(profile: &Path) -> Vec<serde_json::Value> {
    let mut pending = pending_cookies().lock().unwrap_or_else(|e| e.into_inner());
    match pending.iter().position(|(p, _)| p == profile) {
        Some(ix) => pending.swap_remove(ix).1,
        None => Vec::new(),
    }
}

/// The folder of the profile new pages use, as configured.
#[cfg_attr(unix, allow(dead_code))]
pub(crate) fn profile(cx: &App) -> Option<PathBuf> {
    cx.try_global::<Config>().and_then(|c| c.profile.clone())
}

/// The folder name (in the app's data folder) of the default profile;
/// a named profile's folder is this with `-<name>` added.
pub const DEFAULT_PROFILE_FOLDER: &str = "chrome-preview";

/// The WebView2 profile for the preview profile in `folder`: `None` for the
/// default one (WebView2's own "Default", where cookies made before profiles
/// existed live), else the folder's name with what WebView2 refuses left
/// out (letters, digits and `#@$()+-_~. ` only, at most 64 characters, not
/// ending in a dot or space).
#[cfg_attr(unix, allow(dead_code))]
pub(crate) fn webview2_profile_name(folder: &Path) -> Option<String> {
    let name = folder.file_name()?.to_string_lossy();
    if name == DEFAULT_PROFILE_FOLDER {
        return None;
    }
    let kept: String =
        name.chars().filter(|c| c.is_ascii_alphanumeric() || "#@$()+-_~. ".contains(*c)).take(64).collect();
    let kept = kept.trim_end_matches(['.', ' ']).to_owned();
    (!kept.is_empty()).then_some(kept)
}

/// The browser program that owns a user data folder, so its own build
/// decrypts its cookies.
#[cfg(unix)]
fn source_program(user_data: &Path) -> Option<PathBuf> {
    let text = user_data.to_string_lossy().to_lowercase();
    let names: &[&str] = if text.contains("brave") {
        &["Brave Browser", "brave-browser", "brave"]
    } else if text.contains("edge") {
        &["Microsoft Edge", "microsoft-edge", "microsoft-edge-stable"]
    } else if text.contains("chromium") {
        &["Chromium", "chromium", "chromium-browser"]
    } else {
        &["Google Chrome", "google-chrome", "google-chrome-stable"]
    };
    if cfg!(target_os = "macos") {
        names.iter().take(1).map(|n| PathBuf::from(format!("/Applications/{n}.app/Contents/MacOS/{n}"))).find(|p| p.exists())
    } else {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path).flat_map(|dir| names.iter().map(move |n| dir.join(n))).find(|p| p.is_file())
    }
}

/// Changes the engine new pages use, keeping Chrome's profile folder.
/// Open pages switch when they are reloaded.
pub fn set_preference(preference: EnginePreference, cx: &mut App) {
    let profile = cx.try_global::<Config>().and_then(|c| c.profile.clone());
    cx.set_global(Config { preference, profile });
}

/// The engine new pages use, as configured.
pub fn preference(cx: &App) -> EnginePreference {
    cx.try_global::<Config>().map(|c| c.preference).unwrap_or_default()
}

/// The Chromium browser installed here, by name and path, if any. Looked up
/// once per run (`ORBIT_CHROME` names one explicitly).
pub fn chrome_browser() -> Option<(&'static str, &'static Path)> {
    installed_chrome().map(|path| (chrome_name(path), path))
}

fn installed_chrome() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND.get_or_init(find_chrome).as_deref()
}

#[cfg(unix)]
fn find_chrome() -> Option<PathBuf> {
    crate::engine::chrome::discover::find(&crate::engine::chrome::discover::Search::from_env())
}

#[cfg(not(unix))]
fn find_chrome() -> Option<PathBuf> {
    None
}

#[cfg(unix)]
fn chrome_name(path: &Path) -> &'static str {
    crate::engine::chrome::discover::display_name(path)
}

#[cfg(not(unix))]
fn chrome_name(_: &Path) -> &'static str {
    "Chrome"
}

/// What new pages run on in this window, with the configured preference.
pub fn active_engine(cx: &App) -> ActiveEngine {
    let preference = preference(cx);
    let wayland = cfg!(target_os = "linux") && cx.compositor_name() == "Wayland";
    resolve(preference, installed_chrome(), wayland, Platform::current())
}

/// Whether a page can be embedded in this app's windows.
pub fn embeds_pages(cx: &App) -> bool {
    active_engine(cx).embeds()
}

/// How a new view should create its page.
pub(crate) fn engine_choice(cx: &App) -> Result<EngineChoice, ActiveEngine> {
    match active_engine(cx) {
        ActiveEngine::Chrome { path, .. } => {
            let profile = cx
                .try_global::<Config>()
                .and_then(|c| c.profile.clone())
                .unwrap_or_else(|| std::env::temp_dir().join("orbit-chrome-preview"));
            Ok(EngineChoice::Chrome(LaunchSettings { program: path, profile }))
        }
        ActiveEngine::SystemWebView => Ok(EngineChoice::System),
        other => Err(other),
    }
}

/// Stops Chrome as Orbit quits.
pub(crate) fn init(cx: &mut App) {
    #[cfg(unix)]
    cx.on_app_quit(|_| async { crate::engine::chrome::process::shutdown() }).detach();
    let _ = cx;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

fn resolve(preference: EnginePreference, chrome: Option<&Path>, wayland: bool, platform: Platform) -> ActiveEngine {
    let chrome_engine = || chrome.map(|path| ActiveEngine::Chrome { name: chrome_name(path), path: path.to_owned() });
    let system = || if platform == Platform::Linux && wayland { ActiveEngine::NeedsX11 } else { ActiveEngine::SystemWebView };
    match (platform, preference) {
        (Platform::Windows, _) => ActiveEngine::SystemWebView,
        (_, EnginePreference::Chrome) => chrome_engine().unwrap_or(ActiveEngine::ChromeMissing),
        (_, EnginePreference::SystemWebView) => system(),
        (Platform::Linux, EnginePreference::Automatic) => chrome_engine().unwrap_or_else(system),
        (_, EnginePreference::Automatic) => system(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chrome() -> Option<&'static Path> {
        Some(Path::new("/usr/bin/google-chrome"))
    }

    #[test]
    fn linux_prefers_chrome_on_wayland_and_x11() {
        for wayland in [true, false] {
            assert!(resolve(EnginePreference::Automatic, chrome(), wayland, Platform::Linux).is_chrome());
        }
        // Without Chrome, WebKitGTK on X11 and nothing on Wayland.
        assert_eq!(resolve(EnginePreference::Automatic, None, false, Platform::Linux), ActiveEngine::SystemWebView);
        assert_eq!(resolve(EnginePreference::Automatic, None, true, Platform::Linux), ActiveEngine::NeedsX11);
    }

    #[test]
    fn the_choice_is_followed_and_says_what_is_missing() {
        assert_eq!(resolve(EnginePreference::SystemWebView, chrome(), true, Platform::Linux), ActiveEngine::NeedsX11);
        assert_eq!(resolve(EnginePreference::SystemWebView, chrome(), false, Platform::Linux), ActiveEngine::SystemWebView);
        assert_eq!(resolve(EnginePreference::Chrome, None, false, Platform::Linux), ActiveEngine::ChromeMissing);
        assert!(resolve(EnginePreference::Chrome, chrome(), false, Platform::MacOs).is_chrome());
    }

    #[test]
    fn webview2_profiles_follow_the_preview_profile() {
        assert_eq!(webview2_profile_name(Path::new("/data/chrome-preview")), None);
        assert_eq!(webview2_profile_name(Path::new("/data/chrome-preview-work")).as_deref(), Some("chrome-preview-work"));
        assert_eq!(webview2_profile_name(Path::new("/data/a%b. ")).as_deref(), Some("ab"));
        let long = "x".repeat(80);
        assert_eq!(webview2_profile_name(&Path::new("/d").join(&long)).map(|n| n.len()), Some(64));
        assert_eq!(webview2_profile_name(Path::new("/d/%%")), None);
    }

    #[test]
    fn imported_cookies_wait_for_their_profile() {
        let (work, home) = (Path::new("/p/work-test"), Path::new("/p/home-test"));
        add_pending_cookies(work, vec![serde_json::json!({ "name": "a" })]);
        add_pending_cookies(work, vec![serde_json::json!({ "name": "b" })]);
        add_pending_cookies(home, Vec::new());
        assert!(take_pending_cookies(home).is_empty());
        assert_eq!(take_pending_cookies(work).len(), 2);
        assert!(take_pending_cookies(work).is_empty());
    }

    #[test]
    fn macos_and_windows_keep_their_web_views_by_default() {
        assert_eq!(resolve(EnginePreference::Automatic, chrome(), false, Platform::MacOs), ActiveEngine::SystemWebView);
        assert_eq!(resolve(EnginePreference::Automatic, chrome(), false, Platform::Windows), ActiveEngine::SystemWebView);
        assert_eq!(resolve(EnginePreference::Chrome, chrome(), false, Platform::Windows), ActiveEngine::SystemWebView);
    }
}
