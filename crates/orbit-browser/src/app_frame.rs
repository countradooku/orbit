//! A sandboxed web view for an MCP App: a document Orbit hands it as HTML,
//! drawn inline in a GPUI layout, that talks only to its host.
//!
//! The page is the system web view (WKWebView, WebKitGTK on X11), never
//! Chrome, in a private non-persistent data store with no developer tools
//! and no clipboard access. It loads from an HTML string, so its origin is
//! opaque (`about:blank`) and nothing of Orbit's is reachable from it; every
//! navigation away and every new window is refused. The content security
//! policy the engine put first in the document decides what it may fetch.
//!
//! An app talks to its host with `window.parent.postMessage`. A top-level
//! page is its own parent, so a script that runs before the page's own
//! replaces `postMessage` with a send to Orbit ([`AppFrameEvent::Message`]),
//! and Orbit's answers ([`AppFrame::post`]) arrive as `message` events whose
//! source is that parent. A page that posts messages to itself for other
//! reasons sends them to Orbit instead, which ignores what isn't JSON-RPC.
//!
//! Inside a scrolling list a row that scrolls out of the list is not drawn,
//! but a native view stays where it was last placed: the owner calls
//! [`AppFrame::conceal`] for its frames before the list draws, and each
//! frame that is drawn shows itself again.
//!
//! Windows' WebView2 composition engine has no counterpart here yet: there
//! the frame says so ([`AppFrame::unavailable`]).

use gpui_kit::*;

/// What an app frame reports.
#[derive(Clone, Debug, PartialEq)]
pub enum AppFrameEvent {
    /// A message the app posted to its host (text, normally JSON-RPC).
    Message(String),
}

/// Runs before the page's own scripts.
#[cfg_attr(target_os = "windows", allow(dead_code))]
const BRIDGE: &str = r#"(() => {
  const ipc = window.ipc;
  const send = (message) => {
    try { ipc.postMessage(typeof message === "string" ? message : JSON.stringify(message)); } catch (_) {}
  };
  window.postMessage = function (message) { send(message); };
  Object.defineProperty(window, "__orbitHost", {
    value: (message) => window.dispatchEvent(new MessageEvent("message", { data: message, source: window, origin: "null" })),
    writable: false,
    configurable: false,
  });
})();"#;

/// Whether a navigation may happen: only the document Orbit loaded.
#[cfg_attr(target_os = "windows", allow(dead_code))]
fn allowed_navigation(url: &str) -> bool {
    url == "about:blank" || url.starts_with("about:blank#") || url == "about:srcdoc"
}

/// The script that hands `json` to the app.
fn delivery(json: &str) -> String {
    // JSON is a JavaScript expression; a stray U+2028 or U+2029 inside a
    // string ends a line in older engines, so they are escaped.
    let json = json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
    format!("window.__orbitHost && window.__orbitHost({json});")
}

pub struct AppFrame {
    #[cfg(not(target_os = "windows"))]
    view: Option<Entity<gpui_webview::WebView>>,
    unavailable: Option<SharedString>,
    _pump: Task<()>,
}

impl EventEmitter<AppFrameEvent> for AppFrame {}

impl AppFrame {
    /// A frame showing `html`.
    pub fn new(html: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<String>();
        let pump = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(message) = rx.next().await {
                if this.update(cx, |_, cx| cx.emit(AppFrameEvent::Message(message))).is_err() {
                    return;
                }
            }
        });
        #[cfg(not(target_os = "windows"))]
        {
            if cfg!(target_os = "linux") && cx.compositor_name() == "Wayland" {
                return Self {
                    view: None,
                    unavailable: Some("Apps need X11 here: the system web view can't be embedded in a Wayland window.".into()),
                    _pump: pump,
                };
            }
            let builder = wry::WebViewBuilder::new()
                .with_html(html)
                .with_incognito(true)
                .with_devtools(false)
                .with_clipboard(false)
                .with_initialization_script(BRIDGE)
                .with_navigation_handler(|url| allowed_navigation(&url))
                .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                .with_ipc_handler(move |request| {
                    let _ = tx.unbounded_send(request.body().clone());
                });
            match gpui_webview::WebView::build(builder, window, cx) {
                Ok(view) => Self { view: Some(cx.new(|_| view)), unavailable: None, _pump: pump },
                Err(error) => Self {
                    view: None,
                    unavailable: Some(format!("The app couldn’t be shown: {error}").into()),
                    _pump: pump,
                },
            }
        }
        #[cfg(target_os = "windows")]
        {
            let _ = (html, window, tx);
            Self { unavailable: Some("Apps aren’t shown on Windows yet.".into()), _pump: pump }
        }
    }

    /// Why the app can't be drawn here, if it can't.
    pub fn unavailable(&self) -> Option<&SharedString> {
        self.unavailable.as_ref()
    }

    /// Hands the app a message (JSON).
    pub fn post(frame: &Entity<Self>, json: &str, cx: &mut App) {
        let script = delivery(json);
        #[cfg(not(target_os = "windows"))]
        if let Some(view) = frame.read(cx).view.clone() {
            view.update(cx, |view, _| {
                let _ = view.raw().evaluate_script(&script);
            });
        }
        #[cfg(target_os = "windows")]
        let _ = (frame, script, cx);
    }

    /// Hides the native view until it is drawn again (see the module docs).
    pub fn conceal(&self, cx: &App) {
        #[cfg(not(target_os = "windows"))]
        if let Some(view) = &self.view {
            let view = view.read(cx);
            let _ = view.set_geometry(view.bounds(), Bounds::default());
        }
        #[cfg(target_os = "windows")]
        let _ = cx;
    }
}

impl Render for AppFrame {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(not(target_os = "windows"))]
        if let Some(view) = &self.view {
            return div().size_full().child(view.clone()).into_any_element();
        }
        div().size_full().into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{BRIDGE, allowed_navigation, delivery};

    #[test]
    fn only_the_loaded_document_may_be_shown() {
        assert!(allowed_navigation("about:blank"));
        assert!(!allowed_navigation("https://evil.example"));
        assert!(!allowed_navigation("file:///etc/passwd"));
        assert!(!allowed_navigation("about:blankx"));
    }

    #[test]
    fn messages_reach_the_page_as_one_expression() {
        assert_eq!(delivery(r#"{"a":"x\u2028"}"#), "window.__orbitHost && window.__orbitHost({\"a\":\"x\\u2028\"});");
        assert_eq!(delivery("{\"a\":\"\u{2028}\"}"), "window.__orbitHost && window.__orbitHost({\"a\":\"\\u2028\"});");
    }

    #[test]
    fn the_bridge_keeps_its_hook_out_of_the_pages_reach() {
        assert!(BRIDGE.contains("writable: false"));
        assert!(BRIDGE.contains("ipc.postMessage"));
    }
}
