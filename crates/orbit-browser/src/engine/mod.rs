//! The web engines behind a [`BrowserView`](crate::BrowserView).
//!
//! Two kinds, picked per view when its page is created
//! ([`crate::active_engine`]):
//!
//! * **Chrome** ([`chrome`], Linux and macOS): the Chromium browser
//!   installed on the computer, headless, its frames drawn by GPUI.
//! * **The system web view**: WebView2 on Windows, WKWebView on macOS and
//!   WebKitGTK on Linux (X11 only), composited by GPUI Fast.
//!
//! Each exposes the same surface: create it for a window, give it commands,
//! render its page element, and read what it reports through
//! [`EngineEvent`]s sent on a channel. Platform callbacks may run while GPUI
//! is borrowed (WebView2 pumps messages from inside GPUI calls), so they
//! never touch entities: they only send events, which the view applies from
//! a GPUI task.

#[cfg(unix)]
pub(crate) mod chrome;

#[cfg(all(target_os = "windows", feature = "fast"))]
mod webview2;
#[cfg(all(target_os = "windows", feature = "fast"))]
use webview2::Engine as NativeEngine;

#[cfg(not(target_os = "windows"))]
mod wry_engine;
#[cfg(not(target_os = "windows"))]
use wry_engine::Engine as NativeEngine;

#[cfg(all(target_os = "windows", not(feature = "fast")))]
mod unsupported;
#[cfg(all(target_os = "windows", not(feature = "fast")))]
use unsupported::Engine as NativeEngine;

use gpui_kit::{AnyElement, App, Window};
use url::Url;

use crate::{Appearance, Capture, CaptureMode, Viewport};

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::CursorStyle;

/// What an engine reports. Wry reports only part of it.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EngineEvent {
    /// The web view exists and takes commands.
    Ready,
    /// The web view could not be created.
    Unavailable(String),
    /// A navigation of the main frame began.
    NavigationStarted,
    /// A navigation of the main frame ended, with the reason when it failed.
    NavigationFinished(Option<NavigationError>),
    /// The page's address changed: a navigation, a redirect or `history.pushState`.
    UrlChanged(String),
    /// The page's `<title>` changed.
    TitleChanged(String),
    /// Whether there is history to go back or forward to.
    HistoryChanged { can_go_back: bool, can_go_forward: bool },
    /// The page asked for another window, as a `target="_blank"` link does.
    NewWindowRequested(String),
    /// The cursor the page shows under the pointer, or `None` once the
    /// pointer has left the page. Only web views GPUI forwards input to report it.
    CursorChanged(Option<CursorStyle>),
    /// The page's renderer or browser process went away.
    Crashed,
    /// The page took keyboard focus.
    PageFocused,
    /// The address-field shortcut was pressed while the page had the keyboard.
    AddressFocusRequested,
    /// Picking an element or a region started or ended (Chrome).
    CaptureModeChanged(CaptureMode),
    /// An element was picked or pixels were captured (Chrome).
    Captured(Capture),
    /// What a find on the page found: how many matches, and which one is
    /// selected (1-based; 0 with none).
    Found { matches: u32, active: u32 },
}

/// Why a navigation failed, in terms the empty state can explain.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NavigationError {
    /// The connection was refused or could not be made.
    CannotConnect,
    /// The host name did not resolve.
    HostNotFound,
    /// The server did not answer in time.
    TimedOut,
    /// The server's certificate is not trusted.
    Certificate,
    /// The connection dropped while loading.
    ConnectionLost,
    /// Anything else the engine reports.
    Other,
}

impl NavigationError {
    /// A sentence for the error state, saying what happened.
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::CannotConnect => "The server refused the connection.",
            Self::HostNotFound => "The address couldn’t be found. Check it for typos.",
            Self::TimedOut => "The server took too long to answer.",
            Self::Certificate => "The site’s certificate isn’t trusted.",
            Self::ConnectionLost => "The connection was lost while the page loaded.",
            Self::Other => "The page couldn’t be loaded.",
        }
    }
}

/// Where the backend sends what it reports.
pub(crate) type EngineEvents = UnboundedSender<EngineEvent>;

/// Sends an event, ignoring a view that has gone away.
pub(crate) fn report(events: &EngineEvents, event: EngineEvent) {
    let _ = events.unbounded_send(event);
}

/// Which engine a view's page runs on, as resolved when it is created.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EngineChoice {
    /// The installed Chromium browser.
    #[cfg_attr(not(unix), allow(dead_code))]
    Chrome(LaunchSettings),
    /// The platform's web view.
    System,
}

/// Where Chrome is and where its preview profile lives.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LaunchSettings {
    pub program: std::path::PathBuf,
    pub profile: std::path::PathBuf,
}

/// A view's page.
pub(crate) enum Engine {
    System(NativeEngine),
    #[cfg(unix)]
    Chrome(chrome::Engine),
}

/// Calls `$method` on whichever engine this is.
macro_rules! each {
    ($self:ident, $engine:ident => $body:expr) => {
        match $self {
            Engine::System($engine) => $body,
            #[cfg(unix)]
            Engine::Chrome($engine) => $body,
        }
    };
}

impl Engine {
    pub(crate) fn new(
        choice: EngineChoice,
        initial: Option<&Url>,
        events: EngineEvents,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        match choice {
            #[cfg(unix)]
            EngineChoice::Chrome(settings) => {
                let config = chrome::process::LaunchConfig {
                    program: settings.program,
                    profile: settings.profile,
                    scale: window.scale_factor(),
                };
                Self::Chrome(chrome::Engine::new(initial, events, config, window, cx))
            }
            #[cfg(not(unix))]
            EngineChoice::Chrome(_) => Self::System(NativeEngine::new(initial, events, window, cx)),
            EngineChoice::System => Self::System(NativeEngine::new(initial, events, window, cx)),
        }
    }

    pub(crate) fn navigate(&self, url: &Url, cx: &mut App) {
        each!(self, engine => engine.navigate(url, cx))
    }

    pub(crate) fn back(&self, cx: &mut App) {
        each!(self, engine => engine.back(cx))
    }

    pub(crate) fn forward(&self, cx: &mut App) {
        each!(self, engine => engine.forward(cx))
    }

    pub(crate) fn reload(&self, cx: &mut App) {
        each!(self, engine => engine.reload(cx))
    }

    pub(crate) fn stop(&self, cx: &mut App) {
        each!(self, engine => engine.stop(cx))
    }

    /// Opens or closes the developer tools; `Some(open)` where that is known.
    pub(crate) fn toggle_devtools(&self, cx: &mut App) -> Option<bool> {
        each!(self, engine => engine.toggle_devtools(cx))
    }

    /// Whether the developer tools can be opened.
    pub(crate) fn has_devtools(&self) -> bool {
        matches!(self, Engine::System(_))
    }

    pub(crate) fn tracks_history(&self) -> bool {
        each!(self, engine => engine.tracks_history())
    }

    pub(crate) fn set_visible(&self, visible: bool, cx: &mut App) {
        each!(self, engine => engine.set_visible(visible, cx))
    }

    pub(crate) fn focus_parent(&self) {
        each!(self, engine => engine.focus_parent())
    }

    pub(crate) fn page(&self) -> AnyElement {
        each!(self, engine => engine.page())
    }

    pub(crate) fn release(self, cx: &mut App) {
        each!(self, engine => engine.release(cx))
    }

    /// Whether this page runs on Chrome.
    pub(crate) fn is_chrome(&self) -> bool {
        !matches!(self, Engine::System(_))
    }

    /// Whether the page can be picked from and captured (Chrome only).
    pub(crate) fn captures(&self) -> bool {
        !matches!(self, Engine::System(_))
    }

    pub(crate) fn set_capture_mode(&self, mode: CaptureMode, window: &mut Window, cx: &mut App) {
        #[cfg(unix)]
        if let Engine::Chrome(engine) = self {
            engine.set_capture_mode(mode, window, cx);
        }
        let _ = (mode, window, cx);
    }

    /// Sets the page's zoom where the engine can (not WebView2).
    pub(crate) fn set_zoom(&self, zoom: f32, cx: &mut App) {
        each!(self, engine => engine.set_zoom(zoom, cx))
    }

    /// Whether the page can be zoomed.
    pub(crate) fn zooms(&self) -> bool {
        each!(self, engine => engine.zooms())
    }

    /// Lays the page out for a device (Chrome emulates it; the system web
    /// views get a box of its size, see [`Self::emulates`]).
    pub(crate) fn set_viewport(&self, viewport: Viewport, cx: &mut App) {
        #[cfg(unix)]
        if let Engine::Chrome(engine) = self {
            engine.set_viewport(viewport);
        }
        let _ = (viewport, cx);
    }

    /// Tells the page the colour scheme to use (Chrome).
    pub(crate) fn set_appearance(&self, appearance: Appearance, cx: &mut App) {
        #[cfg(unix)]
        if let Engine::Chrome(engine) = self {
            engine.set_appearance(appearance);
        }
        let _ = (appearance, cx);
    }

    /// Whether the engine emulates devices and colour schemes itself (Chrome).
    pub(crate) fn emulates(&self) -> bool {
        !matches!(self, Engine::System(_))
    }

    /// Finds `query` in the page; reports [`EngineEvent::Found`].
    pub(crate) fn find(&self, query: &str, forward: bool, cx: &mut App) {
        each!(self, engine => engine.find(query, forward, cx))
    }

    /// Whether the engine can find in the page.
    pub(crate) fn finds(&self) -> bool {
        each!(self, engine => engine.finds())
    }

    /// Ends a find: the selected match is let go.
    pub(crate) fn stop_finding(&self, cx: &mut App) {
        each!(self, engine => engine.stop_finding(cx))
    }

    pub(crate) fn capture_view(&self, cx: &mut App) {
        #[cfg(unix)]
        if let Engine::Chrome(engine) = self {
            engine.capture_view(cx);
        }
        let _ = cx;
    }
}

/// Finds `query` in the page and selects the next (or previous) match,
/// wrapping around, and answers `{ matches, active }`. Matches are counted
/// in the page's visible text, case-insensitively, as `window.find` finds
/// them. The state lives on `window` under a name pages don't use.
pub(crate) fn find_script(query: &str, forward: bool) -> String {
    let query = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
  const q = {query}, forward = {forward};
  const s = window.__orbitFind__ || (window.__orbitFind__ = {{ q: '', i: 0 }});
  if (!q) {{ s.q = ''; s.i = 0; getSelection().removeAllRanges(); return {{ matches: 0, active: 0 }}; }}
  const text = (document.body ? document.body.innerText : '').toLowerCase();
  const needle = q.toLowerCase();
  let matches = 0;
  for (let at = text.indexOf(needle); at >= 0; at = text.indexOf(needle, at + needle.length)) matches++;
  if (s.q !== q) {{
    s.q = q; s.i = 0;
    getSelection().removeAllRanges();
    if (!matches || !window.find(q, false, false, true)) return {{ matches, active: 0 }};
    s.i = 1;
    return {{ matches, active: 1 }};
  }}
  if (!matches || !window.find(q, false, !forward, true)) return {{ matches, active: 0 }};
  s.i = forward ? (s.i % matches) + 1 : ((s.i - 2 + matches) % matches) + 1;
  return {{ matches, active: s.i }};
}})()"#
    )
}

/// Lets go of a find's selection.
pub(crate) const STOP_FIND_SCRIPT: &str =
    "(() => { if (window.__orbitFind__) { window.__orbitFind__ = null; getSelection().removeAllRanges(); } })()";

/// The event for what [`find_script`] answered.
pub(crate) fn find_result(value: &serde_json::Value) -> EngineEvent {
    let count = |key: &str| value[key].as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32;
    EngineEvent::Found { matches: count("matches"), active: count("active") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_scripts_quote_the_query() {
        let script = find_script("a\"b</script>", false);
        assert!(script.contains(r#"const q = "a\"b</script>", forward = false;"#), "{script}");
        assert_eq!(
            find_result(&serde_json::json!({ "matches": 3, "active": 2 })),
            EngineEvent::Found { matches: 3, active: 2 }
        );
        assert_eq!(find_result(&serde_json::Value::Null), EngineEvent::Found { matches: 0, active: 0 });
    }
}
