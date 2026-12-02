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
    /// Chrome opened the page's developer tools as the page with this
    /// target id, for the owner to show.
    DevToolsOpened(String),
    /// The page's icon, as image bytes, or `None` when it has none.
    FaviconChanged(Option<Vec<u8>>),
    /// The page started or stopped playing sound (muted by Orbit counts as playing).
    AudibleChanged(bool),
    /// A screen recording started or stopped (also by itself, at its length limit).
    RecordingChanged(bool),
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
        attach: Option<String>,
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
                Self::Chrome(chrome::Engine::new(initial, attach, events, config, window, cx))
            }
            #[cfg(not(unix))]
            EngineChoice::Chrome(_) => {
                let _ = attach;
                Self::System(NativeEngine::new(initial, events, window, cx))
            }
            EngineChoice::System => {
                let _ = attach;
                Self::System(NativeEngine::new(initial, events, window, cx))
            }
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

    /// Whether the developer tools can be opened (Chrome opens them as a
    /// page of their own).
    pub(crate) fn has_devtools(&self) -> bool {
        true
    }

    /// Reloads the page bypassing the cache where the engine can; a plain
    /// reload in WKWebView and WebKitGTK.
    pub(crate) fn hard_reload(&self, cx: &mut App) {
        each!(self, engine => engine.hard_reload(cx))
    }

    /// Clears the preview's cache or cookies.
    pub(crate) fn clear_data(&self, what: crate::ClearData, cx: &mut App) {
        each!(self, engine => engine.clear_data(what, cx))
    }

    /// The page's DevTools Protocol session (Chrome only).
    pub(crate) fn session(&self) -> Option<crate::DevToolsSession> {
        #[cfg(unix)]
        if let Engine::Chrome(engine) = self {
            return engine.session().map(crate::DevToolsSession);
        }
        None
    }

    /// Mutes or unmutes the page's sound (not in WebView2).
    pub(crate) fn set_muted(&self, muted: bool, cx: &mut App) {
        each!(self, engine => engine.set_muted(muted, cx))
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

    /// Starts or stops recording the page (Chrome); a stopped recording
    /// arrives as [`EngineEvent::Captured`].
    pub(crate) fn set_recording(&self, recording: bool, cx: &mut App) {
        #[cfg(unix)]
        if let Engine::Chrome(engine) = self {
            engine.set_recording(recording, cx);
        }
        let _ = (recording, cx);
    }

    pub(crate) fn capture_view(&self, cx: &mut App) {
        #[cfg(unix)]
        if let Engine::Chrome(engine) = self {
            engine.capture_view(cx);
        }
        let _ = cx;
    }
}

/// The function [`page_script`] reports through, for each engine: a
/// DevTools binding in Chrome, Wry's IPC channel in the system web views.
pub(crate) const CHROME_SEND: &str = "(kind, value) => { try { orbitPage(JSON.stringify([kind, value])); } catch (_) {} }";
pub(crate) const WRY_SEND: &str =
    "(kind, value) => { try { window.ipc.postMessage(JSON.stringify([kind, value])); } catch (_) {} }";

/// The binding [`CHROME_SEND`] calls.
pub(crate) const PAGE_BINDING: &str = "orbitPage";

/// Runs in every document of the page (main world, before its scripts):
/// mutes and unmutes its sound for Orbit (media elements, and Web Audio
/// contexts, which it suspends), reports whether it plays sound, and reports
/// its icon once loaded (the first `<link rel=icon>`, else `/favicon.ico`,
/// read same-origin, at most 256 KiB, as a data URL).
pub(crate) fn page_script(send: &str) -> String {
    format!(
        r#"(() => {{
  if (window.__orbitAudio__) return;
  const send = {send};
  const st = {{ muted: false, audible: false, contexts: new Set() }};
  Object.defineProperty(window, '__orbitAudio__', {{ value: st }});
  const media = () => document.querySelectorAll('audio, video');
  const apply = (m) => {{
    if (st.muted && !m.muted) {{ m.muted = true; m.__orbitMuted = true; }}
    else if (!st.muted && m.__orbitMuted) {{ m.muted = false; m.__orbitMuted = false; }}
  }};
  const report = () => {{
    let on = false;
    for (const m of media()) if (!m.paused && !m.ended && (!m.muted || m.__orbitMuted) && m.volume > 0) on = true;
    for (const c of st.contexts) if (c.state === 'running' || c.__orbitSuspended) on = true;
    if (on !== st.audible) {{ st.audible = on; send('audio', on ? 'on' : 'off'); }}
  }};
  st.set = (muted) => {{
    st.muted = muted;
    for (const m of media()) apply(m);
    for (const c of st.contexts) {{
      if (muted && c.state === 'running') {{ c.__orbitSuspended = true; c.suspend(); }}
      else if (!muted && c.__orbitSuspended) {{ c.__orbitSuspended = false; c.resume(); }}
    }}
    report();
  }};
  for (const type of ['play', 'playing', 'pause', 'ended', 'volumechange', 'emptied']) {{
    addEventListener(type, (event) => {{
      if (!(event.target instanceof HTMLMediaElement)) return;
      if (type === 'play' || type === 'playing') apply(event.target);
      report();
    }}, true);
  }}
  for (const name of ['AudioContext', 'webkitAudioContext']) {{
    const Base = window[name];
    if (typeof Base !== 'function') continue;
    window[name] = class extends Base {{
      constructor(...args) {{
        super(...args);
        st.contexts.add(this);
        this.addEventListener('statechange', report);
        if (st.muted) {{ this.__orbitSuspended = true; this.suspend(); }}
      }}
    }};
  }}
  const icon = async () => {{
    try {{
      const link = document.querySelector('link[rel~="icon" i], link[rel="apple-touch-icon" i]');
      const href = link && link.href ? link.href : new URL('/favicon.ico', location.href).href;
      if (href.startsWith('data:')) {{ send('icon', href); return; }}
      if (!/^https?:/.test(href)) {{ send('icon', ''); return; }}
      const reply = await fetch(href, {{ credentials: 'same-origin' }});
      const bytes = reply.ok ? new Uint8Array(await reply.arrayBuffer()) : new Uint8Array();
      if (!bytes.length || bytes.length > 262144) {{ send('icon', ''); return; }}
      let text = '';
      for (let i = 0; i < bytes.length; i += 8192) text += String.fromCharCode(...bytes.subarray(i, i + 8192));
      send('icon', 'data:;base64,' + btoa(text));
    }} catch (_) {{ send('icon', ''); }}
  }};
  if (document.readyState === 'complete') icon(); else addEventListener('load', icon, {{ once: true }});
}})();"#
    )
}

/// Mutes (or unmutes) the page's sound, through [`page_script`].
pub(crate) fn mute_script(muted: bool) -> String {
    format!("window.__orbitAudio__ && window.__orbitAudio__.set({muted})")
}

/// The event for a message [`page_script`] sent.
pub(crate) fn page_message(message: &str) -> Option<EngineEvent> {
    let (kind, value): (String, String) = serde_json::from_str(message).ok()?;
    match kind.as_str() {
        "audio" => Some(EngineEvent::AudibleChanged(value == "on")),
        "icon" => Some(EngineEvent::FaviconChanged(data_url_bytes(&value))),
        _ => None,
    }
}

/// The bytes of a base64 `data:` URL, if it is one and is an image GPUI reads.
pub(crate) fn data_url_bytes(url: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let (head, data) = url.strip_prefix("data:")?.split_once(',')?;
    let bytes = if head.ends_with(";base64") {
        base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?
    } else {
        // An inline SVG, percent-encoded.
        url::form_urlencoded::parse(format!("x={data}").as_bytes()).next()?.1.into_owned().into_bytes()
    };
    crate::favicon::image_format(&bytes).map(|_| bytes)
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
    fn page_messages_report_sound_and_icons() {
        assert_eq!(page_message(r#"["audio","on"]"#), Some(EngineEvent::AudibleChanged(true)));
        assert_eq!(page_message(r#"["audio","off"]"#), Some(EngineEvent::AudibleChanged(false)));
        assert_eq!(page_message(r#"["icon",""]"#), Some(EngineEvent::FaviconChanged(None)));
        // A 1×1 PNG.
        let png = "data:;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        let Some(EngineEvent::FaviconChanged(Some(bytes))) = page_message(&format!(r#"["icon","{png}"]"#)) else {
            panic!("a PNG icon")
        };
        assert_eq!(&bytes[1..4], b"PNG");
        assert!(data_url_bytes("data:image/svg+xml,%3Csvg%20xmlns%3D%27x%27%3E%3C%2Fsvg%3E").is_some());
        // Not an image, or not a message.
        assert_eq!(data_url_bytes("data:;base64,aGVsbG8="), None);
        assert_eq!(page_message("[1]"), None);
        assert!(page_script(CHROME_SEND).contains("orbitPage(JSON.stringify"));
        assert_eq!(mute_script(true), "window.__orbitAudio__ && window.__orbitAudio__.set(true)");
    }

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
