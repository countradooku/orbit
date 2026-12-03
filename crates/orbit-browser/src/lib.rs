//! Orbit's preview browser: a native web page inside the GPUI Kit window.
//!
//! [`BrowserView`] is an address toolbar over a platform web view. It is
//! meant for previewing the dev server an agent runs: give it a URL, or let
//! [`detect_urls`] find one in terminal output and offer it:
//!
//! ```ignore
//! let browser = cx.new(|cx| BrowserView::new(window, cx));
//! browser.update(cx, |browser, cx| browser.set_suggested_urls(orbit_browser::detect_urls(&output), cx));
//! cx.subscribe(&browser, |this, _, event, cx| match event {
//!     BrowserEvent::TitleChanged(title) => this.set_tab_title(title.clone(), cx),
//!     BrowserEvent::UrlChanged(_) | BrowserEvent::LoadingChanged(_) => cx.notify(),
//! }).detach();
//! ```
//!
//! Call [`init`] once after `gpui_kit::init` to register the key bindings.
//!
//! # How the page is embedded
//!
//! A preview that hides GPUI's menus, popovers, dialogs and tooltips behind
//! the page is not usable, so the page must be *composited* with the window,
//! not laid over it as a child window. There are two engines:
//!
//! | Engine | Where | Embedding |
//! | --- | --- | --- |
//! | Chrome | Linux (the default when installed), macOS (by choice) | The Chromium browser installed on the computer runs headless; its screencast frames are decoded off the UI thread and drawn as a GPUI texture, and GPUI's input is sent back over the DevTools Protocol. The page is an image in the window, so overlays draw over it on Wayland and X11 alike. |
//! | WebView2 (Edge) | Windows | A WebView2 *composition controller* renders into a DirectComposition visual that GPUI Fast stacks under its overlays. GPUI forwards mouse and wheel input to it; the keyboard reaches it directly. |
//! | WKWebView | macOS (the default) | `gpui-webview` (Wry) registers the view in the window's composition tree. |
//! | WebKitGTK | Linux without Chrome | `gpui-webview` builds the view in a composition surface, an X11 child window under GPUI's overlay window. Only on X11 (XWayland under a Wayland session): WebKitGTK cannot embed into a Wayland surface. |
//!
//! [`configure`] sets which one new pages use ([`EnginePreference`]:
//! Automatic, Chrome or the system web view) and where Chrome keeps its
//! profile. Where no engine can embed (WebKitGTK on a native Wayland window
//! without Chrome), [`embeds_pages`] says so, and a [`BrowserView`] shows why
//! instead of failing, with "Open in browser" and, when its owner
//! [offers it](BrowserView::offer_x11_switch), "Switch to X11 and restart"
//! ([`BrowserEvent::SwitchToX11`]). The owner should open links in the system
//! browser there too.
//!
//! # Chrome
//!
//! One headless Chrome per Orbit process, started with the first page and
//! stopped with the last, never outliving Orbit (its process group is killed
//! when the last page goes, Linux kills it with Orbit, and Chrome quits when
//! its pipe closes). It talks only over `--remote-debugging-pipe`, so no
//! local process can drive it, and keeps its own profile in Orbit's data
//! folder, never the user's. Frames are JPEG screencasts at the window's
//! device scale, so the page is sharp on HiDPI screens; each page follows
//! its window's scale as it changes (a move to another monitor).
//!
//! Because the page is a DevTools target, a view can also [pick an
//! element](BrowserView::set_capture_mode) (Chrome highlights what is under
//! the pointer; a click reports a selector, the element's HTML and a crop of
//! it) or capture a region or the whole view as a PNG
//! ([`BrowserEvent::Captured`]). The system web views offer neither, and the
//! toolbar says so.
//!
//! Why not one crate for every system web view: `gpui-webview` (GPUI Kit's
//! Wry integration) embeds WebView2 as a child window, which covers every
//! GPUI overlay in its bounds and needs GPUI's DirectComposition turned off.
//! GPUI Fast's own `native_webview` example shows the composition-controller
//! path instead, which keeps DirectComposition and puts overlays above the
//! page; that is what the Windows backend does. On macOS and Linux
//! `gpui-webview` already uses GPUI Fast's composition, and Wry handles the
//! engines.
//!
//! The `fast` feature (on by default) selects GPUI Fast. Without it, macOS
//! and Linux still embed system web views, but over GPUI's overlays, Chrome
//! frames are drawn as images instead of dynamic textures, and Windows shows
//! an explanation with "Open in system browser" instead of a page.
//!
//! # Lifetime and cost
//!
//! No page, and so no browser process, exists until a view is first
//! rendered with an address. [`BrowserView::suspend`] releases it and keeps
//! the address; dropping the view releases it as well. A hidden Chrome page
//! stops its screencast. WebView2 shares one browser process per Orbit
//! process, with its data under `%LOCALAPPDATA%\Orbit\WebView2`.

mod address;
mod app_frame;
mod engine;
mod probe;
mod view;

mod capture;
mod cookie_import;
#[cfg_attr(not(unix), allow(dead_code))]
mod keys;
mod engines;
mod annotate;
mod favicon;
mod recording;
mod options;
mod tabs;

pub use address::{AddressError, detect_urls, host_label, is_loopback, parse_address, port_url};
pub use app_frame::{AppFrame, AppFrameEvent};
pub use capture::{Capture, CaptureMode, PickedElement, Screenshot};
pub use engines::{
    ActiveEngine, DEFAULT_PROFILE_FOLDER, EnginePreference, active_engine, chrome_browser, configure, cookie_sources, embeds_pages,
    import_cookies, preference, set_preference, set_profile,
};
pub use options::{
    Appearance, ClearData, DEVICES, Device, PageDefaults, PageLayout, SearchEngine, Viewport, ZOOM_STEPS, page_defaults,
    resolve_address,
    set_page_defaults, step_zoom, zoom_label,
};
pub use tabs::{BrowserTabs, MAX_TABS, RELEASE_HIDDEN_TAB};
pub use url::Url;
pub use annotate::{AnnotateTool, Annotation};

/// A Chrome page's DevTools Protocol session, for driving it from a task
/// (agent automation): `call` sends a command and resolves with its reply.
#[derive(Clone)]
pub struct DevToolsSession(#[cfg(unix)] engine::chrome::target::Handle);

impl DevToolsSession {
    /// Sends `method` with `params` to the page and waits for the reply.
    pub fn call(&self, method: &str, params: serde_json::Value) -> impl std::future::Future<Output = anyhow::Result<serde_json::Value>> + Send + 'static + use<> {
        #[cfg(unix)]
        {
            self.0.call(method, params)
        }
        #[cfg(not(unix))]
        {
            let _ = (method, params);
            async { Err(anyhow::anyhow!("no DevTools session")) }
        }
    }
}
pub use recording::Recording;

/// How a page sees a key press, as the DevTools Protocol's
/// `Input.dispatchKeyEvent` takes it: for driving a page that isn't
/// embedded here (a page of a remote host's browser).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageKey {
    /// `KeyboardEvent.key`: the character, or the key's name.
    pub key: String,
    /// `KeyboardEvent.code`: the physical key on a US layout.
    pub code: String,
    /// The Windows virtual key code (`keyCode`).
    pub key_code: u32,
    /// What the key types (empty for none).
    pub text: String,
    /// The DevTools modifier bits: Alt 1, Ctrl 2, Meta 4, Shift 8.
    pub modifiers: u8,
}

/// The page's view of `keystroke`; `None` for keys a page never sees (a
/// bare modifier, or a name Orbit doesn't know).
pub fn page_key(keystroke: &gpui_kit::Keystroke) -> Option<PageKey> {
    let info = keys::key_info(keystroke)?;
    Some(PageKey {
        key: info.key,
        code: info.code.to_owned(),
        key_code: info.key_code,
        text: info.text.unwrap_or_default(),
        modifiers: keys::modifier_bits(&keystroke.modifiers),
    })
}
pub use view::{BrowserEvent, BrowserView, LoopbackRoute, ServerOffer};

use gpui_kit::{App, KeyBinding, actions};

/// The key context of the page itself while it has the keyboard (Chrome):
/// Orbit's bindings that would take a key a page needs (Escape, `?`) should
/// exclude it, as they exclude text fields.
pub const PAGE_CONTEXT: &str = "BrowserPage";

/// The key context of a [`BrowserView`]. Its bindings apply while GPUI has
/// the keyboard (the toolbar, the address field); the page takes keys first
/// while it has focus, and handles Back, Forward, Reload and its developer
/// tools itself. Ctrl+L reaches the address field from the page on Windows.
pub const KEY_CONTEXT: &str = "BrowserView";

actions!(
    browser,
    [
        /// Goes back in the page's history.
        Back,
        /// Goes forward in the page's history.
        Forward,
        /// Reloads the page, or tries a failed address again.
        Reload,
        /// Stops loading.
        Stop,
        /// Focuses the address field.
        FocusAddress,
        /// Opens the address in the system browser.
        OpenInSystemBrowser,
        /// Opens or closes the page's developer tools.
        ToggleDevTools,
        /// Starts picking an element of the page for the composer.
        PickElement,
        /// Starts selecting a region of the page to capture.
        CaptureRegion,
        /// Tab inside the page: its next field, not Orbit's next control.
        PageTab,
        /// Shift+Tab inside the page.
        PageTabBack,
        /// Opens the find bar, or selects its text when open.
        FindInPage,
        /// Closes the find bar.
        CloseFind,
        /// Makes the page bigger.
        ZoomInPage,
        /// Makes the page smaller.
        ZoomOutPage,
        /// Shows the page at 100%.
        ResetPageZoom,
        /// Reloads the page without its cache.
        HardReload,
        /// Starts or stops recording the page (Chrome).
        ToggleRecording,
    ]
);

/// The key context of the find bar's field.
pub const FIND_CONTEXT: &str = "BrowserFind";

/// Registers the browser's key bindings. Call once at startup, after
/// `gpui_kit::init` and before building menus.
pub fn init(cx: &mut App) {
    let context = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("alt-left", Back, context),
        KeyBinding::new("alt-right", Forward, context),
        KeyBinding::new("f5", Reload, context),
        KeyBinding::new("f12", ToggleDevTools, context),
        KeyBinding::new("tab", PageTab, Some(PAGE_CONTEXT)),
        KeyBinding::new("shift-tab", PageTabBack, Some(PAGE_CONTEXT)),
        KeyBinding::new("escape", CloseFind, Some(FIND_CONTEXT)),
    ]);
    engines::init(cx);
    // `KeyBinding::new` does not resolve `secondary-`, so spell it per OS.
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-r", Reload, context),
        KeyBinding::new("cmd-shift-r", HardReload, context),
        KeyBinding::new("cmd-l", FocusAddress, context),
        KeyBinding::new("cmd-shift-o", OpenInSystemBrowser, context),
        KeyBinding::new("cmd-[", Back, context),
        KeyBinding::new("cmd-]", Forward, context),
        KeyBinding::new("cmd-alt-i", ToggleDevTools, context),
        KeyBinding::new("cmd-f", FindInPage, context),
        KeyBinding::new("cmd-=", ZoomInPage, context),
        KeyBinding::new("cmd-+", ZoomInPage, context),
        KeyBinding::new("cmd--", ZoomOutPage, context),
        KeyBinding::new("cmd-0", ResetPageZoom, context),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-r", Reload, context),
        KeyBinding::new("ctrl-shift-r", HardReload, context),
        KeyBinding::new("shift-f5", HardReload, context),
        KeyBinding::new("ctrl-l", FocusAddress, context),
        KeyBinding::new("ctrl-shift-o", OpenInSystemBrowser, context),
        KeyBinding::new("ctrl-shift-i", ToggleDevTools, context),
        KeyBinding::new("ctrl-f", FindInPage, context),
        KeyBinding::new("ctrl-=", ZoomInPage, context),
        KeyBinding::new("ctrl-+", ZoomInPage, context),
        KeyBinding::new("ctrl--", ZoomOutPage, context),
        KeyBinding::new("ctrl-0", ResetPageZoom, context),
    ]);
}
