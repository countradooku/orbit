//! [`BrowserView`]: the toolbar, the embedded page and its states.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
    progress::Progress,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use url::Url;

use crate::address::{NewWindowTarget, host_label, is_loopback, new_window_target};
use crate::engine::{Engine, EngineEvent, NavigationError};
use crate::engines::{ActiveEngine, engine_choice};
use crate::{
    Appearance, Back, Capture, CaptureMode, CaptureRegion, ClearData, CloseFind, DEVICES, FIND_CONTEXT, FindInPage,
    FocusAddress, Forward, HardReload, KEY_CONTEXT, OpenInSystemBrowser, PageLayout, PickElement, Reload, ResetPageZoom,
    Stop, ToggleDevTools, ToggleRecording, Viewport, ZoomInPage, ZoomOutPage, probe, step_zoom, zoom_label,
};

/// Maps a loopback address to where it really opens; see
/// [`BrowserView::set_loopback_route`].
pub type LoopbackRoute = std::rc::Rc<dyn Fn(&Url) -> Option<Url>>;

/// How often an unreachable local server is asked again.
const RETRY_INTERVAL: Duration = Duration::from_millis(1000);

/// What a [`BrowserView`] tells its owner.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserEvent {
    /// The page's title changed; `None` while a new page has none yet.
    TitleChanged(Option<SharedString>),
    /// The address changed: the owner navigated, or the page did (a link, a
    /// redirect, `history.pushState`).
    UrlChanged(Option<Url>),
    /// The page started (`true`) or finished (`false`) loading.
    LoadingChanged(bool),
    /// The user asked to restart the app on X11 so pages can be embedded
    /// (offered with [`BrowserView::offer_x11_switch`] on Wayland).
    SwitchToX11,
    /// Picking an element or a region started or ended.
    CaptureModeChanged(CaptureMode),
    /// An element was picked, or the view or a region of it was captured,
    /// for the owner to hand to the composer (Chrome only).
    Captured(Capture),
    /// The user asked to stop the local server at this address (one
    /// [offered](BrowserView::set_local_servers) as stoppable).
    StopServer(Url),
    /// [`BrowserTabs`](crate::BrowserTabs): another tab shows.
    ActiveTabChanged,
    /// [`BrowserTabs`](crate::BrowserTabs): a tab opened or closed, or a
    /// tab's address changed.
    TabsChanged,
    /// Chrome opened the page's developer tools as a page of their own;
    /// [`BrowserTabs`](crate::BrowserTabs) shows them in a tab.
    DevToolsOpened,
    /// The page's developer tools should close (their tab, with Chrome).
    DevToolsClosed,
    /// The page's icon, or whether it plays sound or is muted, changed.
    AudioChanged,
    /// The user removed this address from the recently opened ones
    /// ([`BrowserView::set_recent_urls`]).
    ForgetRecent(Url),
    /// [`BrowserTabs`](crate::BrowserTabs): the user asked to move the
    /// preview to a window of its own (`floating`: a small one that stays
    /// above other windows, picture-in-picture).
    PopOut { floating: bool },
    /// [`BrowserTabs`](crate::BrowserTabs): the user asked for the running
    /// simulators and emulators.
    OpenDevices,
    /// [`BrowserTabs`](crate::BrowserTabs): the user asked to open the shown
    /// address (if any) in the host's own browser (offered with
    /// [`BrowserTabs::set_host_browser`](crate::BrowserTabs::set_host_browser)).
    OpenOnHost(Option<Url>),
}

/// A local server the empty page offers: its address, who runs it, and
/// whether the owner can stop it.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerOffer {
    url: Url,
    detail: SharedString,
    stoppable: bool,
}

impl ServerOffer {
    /// `detail` says who runs it, such as "node · this thread".
    pub fn new(url: Url, detail: impl Into<SharedString>) -> Self {
        Self { url, detail: detail.into(), stoppable: false }
    }

    /// Offers Stop, which emits [`BrowserEvent::StopServer`].
    pub fn stoppable(mut self, stoppable: bool) -> Self {
        self.stoppable = stoppable;
        self
    }

    pub fn url(&self) -> &Url {
        &self.url
    }
}

/// What the area below the toolbar shows.
#[derive(Clone, Debug, PartialEq)]
enum Page {
    /// No address yet.
    Blank,
    /// Asking whether a local server answers before loading it. A page
    /// already shown stays visible meanwhile.
    Probing,
    /// The web view shows the page.
    Live,
    /// Nothing listens at a local address. Asked again every second, and
    /// loaded as soon as it answers.
    Unreachable,
    /// The page failed to load.
    Failed(NavigationError),
    /// The page's browser process went away.
    Crashed,
    /// No web view could be created.
    Unavailable(SharedString),
    /// The window runs on Wayland, where no page can be embedded.
    NeedsX11,
    /// Chrome was chosen for the preview, and none is installed.
    ChromeMissing,
}

/// A preview browser: an address toolbar over a native web page.
///
/// Owns its web view, which is created the first time the view is rendered
/// with an address to show, so a browser that is never shown costs no
/// browser process. [`suspend`](Self::suspend) releases the web view while
/// keeping the address; dropping the view releases it too.
///
/// The page is a platform web view (WebView2, WKWebView or WebKitGTK)
/// composited inside the GPUI window; GPUI menus, popovers, dialogs and
/// tooltips draw above it (see the crate docs for the platform details).
/// While the page has keyboard focus it takes keys first, as a browser does.
///
/// Local addresses (`localhost`, `127.0.0.1`…) are probed before loading, so
/// a dev server that is not running shows "Nothing is listening on
/// localhost:3000" at once, and the page loads by itself when the server
/// comes up.
pub struct BrowserView {
    focus_handle: FocusHandle,
    address: Entity<InputState>,
    url: Option<Url>,
    title: Option<SharedString>,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    devtools_open: bool,
    capture_mode: CaptureMode,
    page: Page,
    engine: Option<Engine>,
    engine_ready: bool,
    /// Whether creating the engine is already scheduled.
    engine_scheduled: bool,
    visible: bool,
    suggestions: Vec<Url>,
    /// Servers listening on this computer, offered under the suggestions.
    servers: Vec<ServerOffer>,
    /// Addresses opened lately, newest first, offered on the empty page.
    recent: Vec<Url>,
    /// Whether the Wayland explanation offers "Switch to X11 and restart".
    offer_x11: bool,
    /// The page's zoom, colour scheme and screen; new pages start from
    /// [`crate::page_defaults`].
    zoom: f32,
    appearance: Appearance,
    viewport: Viewport,
    /// The find bar's field, and whether the bar shows.
    find: Entity<InputState>,
    find_open: bool,
    /// What the last find found: matches and the selected one.
    found: Option<(u32, u32)>,
    /// A Chrome page this view takes over instead of opening one (the
    /// developer tools of another tab).
    attach: Option<String>,
    /// Developer tools Chrome opened for this page, until the owner takes them.
    devtools_page: Option<String>,
    /// Where the page area was last laid out, in window pixels.
    content_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// A freeform page's edge being dragged.
    freeform_drag: Option<FreeformDrag>,
    /// The page's icon, once it reported one.
    favicon: Option<std::sync::Arc<Image>>,
    /// Whether the page plays sound, and whether Orbit mutes it.
    audible: bool,
    muted: bool,
    /// Annotating: the tool, the marks so far, the one being drawn and the
    /// note. While the screenshot for "Add to message" is taken, the marks
    /// wait in `annotation_pending` with the page's drawn size.
    annotating: bool,
    annotate_tool: crate::AnnotateTool,
    marks: Vec<crate::annotate::Mark>,
    drawing: Option<crate::annotate::Mark>,
    note: Entity<InputState>,
    annotation_pending: Option<(Vec<crate::annotate::Mark>, (f32, f32), String)>,
    /// Shown small (a mini player): no toolbar, and a page that fills the
    /// panel keeps the size it had, scaled down to fit.
    compact: bool,
    /// The viewport the page had before it was shown compact.
    compact_viewport: Option<Viewport>,
    /// Where an agent last clicked (CSS pixels) and when, for the pointer
    /// drawn there.
    agent_pointer: Option<((f32, f32), std::time::Instant)>,
    /// When the screen recording being made started.
    recording_since: Option<std::time::Instant>,
    /// Repaints the recording's elapsed time each second.
    _recording_clock: Task<()>,
    /// Where loopback addresses really open (see [`Self::set_loopback_route`]).
    loopback_route: Option<LoopbackRoute>,
    _engine_events: Task<()>,
    probe: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BrowserEvent> for BrowserView {}

impl Focusable for BrowserView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BrowserView {
    /// A browser with no page. Nothing native is created until it is shown
    /// with an address.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = cx.new(|cx| InputState::new(window, cx).placeholder("Search, address or port"));
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("Find on page"));
        let note = cx.new(|cx| InputState::new(window, cx).placeholder("Add a note about the marks"));
        let defaults = crate::page_defaults(cx);
        let subscriptions = vec![
            cx.subscribe_in(&address, window, Self::on_address_event),
            cx.subscribe_in(&find, window, Self::on_find_event),
            cx.on_release(|this, cx| {
                if let Some(engine) = this.engine.take() {
                    engine.release(cx);
                }
            }),
        ];
        Self {
            focus_handle: cx.focus_handle(),
            address,
            url: None,
            title: None,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            devtools_open: false,
            capture_mode: CaptureMode::None,
            page: Page::Blank,
            engine: None,
            engine_ready: false,
            engine_scheduled: false,
            visible: true,
            suggestions: Vec::new(),
            servers: Vec::new(),
            recent: Vec::new(),
            offer_x11: false,
            zoom: defaults.zoom,
            appearance: defaults.appearance,
            viewport: defaults.viewport,
            find,
            find_open: false,
            found: None,
            attach: None,
            devtools_page: None,
            content_bounds: Rc::default(),
            freeform_drag: None,
            favicon: None,
            audible: false,
            muted: false,
            annotating: false,
            annotate_tool: crate::AnnotateTool::Pen,
            marks: Vec::new(),
            drawing: None,
            note,
            annotation_pending: None,
            compact: false,
            compact_viewport: None,
            agent_pointer: None,
            recording_since: None,
            _recording_clock: Task::ready(()),
            loopback_route: None,
            _engine_events: Task::ready(()),
            probe: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }

    /// The page's address, or the address being loaded.
    pub fn url(&self) -> Option<&Url> {
        self.url.as_ref()
    }

    /// The page's title, once it has one.
    pub fn title(&self) -> Option<&SharedString> {
        self.title.as_ref()
    }

    /// Whether a page is loading, or a local server is being asked.
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Whether the web view has been released by [`suspend`](Self::suspend)
    /// or was never created.
    pub fn is_suspended(&self) -> bool {
        self.engine.is_none()
    }

    /// Whether the page is shown. See [`set_visible`](Self::set_visible).
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Offers "Switch to X11 and restart" where pages can't be embedded,
    /// which emits [`BrowserEvent::SwitchToX11`] for the owner to act on.
    pub fn offer_x11_switch(&mut self, offer: bool, cx: &mut Context<Self>) {
        if self.offer_x11 != offer {
            self.offer_x11 = offer;
            cx.notify();
        }
    }

    /// Sends loopback addresses through `route` before loading them: a page
    /// of another computer's `localhost` opens at the address its tunnel
    /// listens on here. `route` returns `None` to load an address as it is.
    pub fn set_loopback_route(&mut self, route: Option<LoopbackRoute>) {
        self.loopback_route = route;
    }

    /// Loads `url`, probing a local server first.
    pub fn navigate(&mut self, url: Url, window: &mut Window, cx: &mut Context<Self>) {
        // A routed address is served by a forward here, which accepts
        // whether or not the server behind it is up: it is loaded without
        // asking it first.
        let (url, probe) = match &self.loopback_route {
            Some(route) if is_loopback(&url) => (route(&url).unwrap_or(url), false),
            _ => {
                let probe = is_loopback(&url);
                (url, probe)
            }
        };
        self.set_url(Some(url.clone()), window, cx);
        self.set_title(None, cx);
        if let Some(page) = no_engine_page(&crate::active_engine(cx)) {
            self.probe = Task::ready(());
            self.set_loading(false, cx);
            self.set_page(page, cx);
        } else if probe {
            self.set_page(Page::Probing, cx);
            self.set_loading(true, cx);
            self.probe_then_load(url, window, cx);
        } else {
            self.probe = Task::ready(());
            self.load(cx);
        }
    }

    /// Loads what was typed: a URL, `localhost:3000`, a port such as
    /// `3000`, or else a search with the configured engine.
    pub fn open_address(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Url, crate::AddressError> {
        let url = crate::resolve_address(text, &crate::page_defaults(cx).search)?;
        self.navigate(url.clone(), window, cx);
        Ok(url)
    }

    /// Offers these addresses, such as the dev servers
    /// [`detect_urls`](crate::detect_urls) found, while no page is open.
    pub fn set_suggested_urls(&mut self, urls: Vec<Url>, cx: &mut Context<Self>) {
        if self.suggestions != urls {
            self.suggestions = urls;
            cx.notify();
        }
    }

    /// Offers these local servers (each with Open, and Stop when it is
    /// stoppable) while no page is open or nothing listens at the address.
    pub fn set_local_servers(&mut self, servers: Vec<ServerOffer>, cx: &mut Context<Self>) {
        if self.servers != servers {
            self.servers = servers;
            cx.notify();
        }
    }

    /// Offers these addresses, opened lately (newest first), on the empty
    /// page, each with Open and Remove ([`BrowserEvent::ForgetRecent`]).
    pub fn set_recent_urls(&mut self, urls: Vec<Url>, cx: &mut Context<Self>) {
        if self.recent != urls {
            self.recent = urls;
            cx.notify();
        }
    }

    /// Whether the view shows the local servers now: no page is open, or
    /// nothing listens at its address. An owner looks for servers only then.
    pub fn shows_servers(&self) -> bool {
        self.visible && matches!(self.page, Page::Blank | Page::Unreachable)
    }

    /// Shows or hides the page without releasing it. Call it with `false`
    /// when the panel holding this view stops rendering it: the page is a
    /// native surface that otherwise stays where it was last laid out.
    /// `true` also resumes a [suspended](Self::suspend) view.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        self.sync_page_visibility(cx);
        cx.notify();
    }

    /// Hides the page and releases the web view and its browser process,
    /// keeping the address. [`set_visible(true)`](Self::set_visible) loads
    /// the address again in a new web view.
    pub fn suspend(&mut self, cx: &mut Context<Self>) {
        self.visible = false;
        self.release_engine(cx);
        self.set_loading(false, cx);
        cx.notify();
    }

    /// Goes back in the page's history.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        if let Some(engine) = &self.engine {
            engine.back(cx);
        }
    }

    /// Goes forward in the page's history.
    pub fn forward(&mut self, cx: &mut Context<Self>) {
        if let Some(engine) = &self.engine {
            engine.forward(cx);
        }
    }

    /// Reloads the page, or tries an address that failed again.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The engine was changed in settings: the page moves to the new one.
        if let Some(engine) = &self.engine
            && engine.is_chrome() != crate::active_engine(cx).is_chrome()
        {
            self.release_engine(cx);
            if let Some(url) = self.url.clone() {
                self.navigate(url, window, cx);
            }
            return;
        }
        match (&self.page, &self.engine) {
            (Page::Live, Some(engine)) if self.engine_ready => engine.reload(cx),
            _ => {
                if matches!(self.page, Page::Crashed | Page::Unavailable(_)) {
                    self.release_engine(cx);
                }
                if let Some(url) = self.url.clone() {
                    self.navigate(url, window, cx);
                }
            }
        }
    }

    /// Reloads the page fetching everything again, not from the cache
    /// (WKWebView and WebKitGTK reload as usual).
    pub fn hard_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (&self.page, &self.engine) {
            (Page::Live, Some(engine)) if self.engine_ready => engine.hard_reload(cx),
            _ => self.reload(window, cx),
        }
    }

    /// Clears the preview profile's cache or cookies (every tab's, as a
    /// browser does) and says so.
    pub fn clear_data(&mut self, what: ClearData, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = &self.engine else { return };
        engine.clear_data(what, cx);
        let message = match (what, engine.is_chrome() || cfg!(windows)) {
            (ClearData::Cache, true) => "Cleared the preview’s cache",
            // Wry clears the cache with every other kind of site data.
            (ClearData::Cache, false) => "Cleared the preview’s cache and site data",
            (ClearData::Cookies, _) => "Cleared the preview’s cookies",
        };
        window.push_notification(Notification::success(message), cx);
    }

    /// Takes over the Chrome page `target` (developer tools Chrome opened)
    /// instead of opening a page, showing it as `url`.
    pub(crate) fn attach_page(&mut self, target: String, url: Url, cx: &mut Context<Self>) {
        self.release_engine(cx);
        self.attach = Some(target);
        self.url = Some(url);
        self.set_page(Page::Live, cx);
        cx.notify();
    }


    /// The developer tools page Chrome opened for this page, once.
    pub(crate) fn take_devtools_page(&mut self) -> Option<String> {
        self.devtools_page.take()
    }

    /// Tells the view whether its developer tools are open (their tab, with Chrome).
    pub(crate) fn set_devtools_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.devtools_open != open {
            self.devtools_open = open;
            cx.notify();
        }
    }

    /// Stops loading.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.page == Page::Probing {
            self.probe = Task::ready(());
            self.set_page(if self.engine.is_some() { Page::Live } else { Page::Blank }, cx);
        }
        if let Some(engine) = &self.engine {
            engine.stop(cx);
        }
        self.set_loading(false, cx);
    }

    /// An address the user just picked can't show here (Wayland): it opens
    /// in the system browser at once.
    fn open_outside_if_needed(&mut self, cx: &mut Context<Self>) {
        if !crate::embeds_pages(cx) {
            self.open_in_system_browser(cx);
        }
    }

    /// Opens the address in the system's default browser.
    pub fn open_in_system_browser(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = &self.url {
            cx.open_url(url.as_str());
        }
    }

    /// The page's DevTools Protocol session, while a Chrome page is shown.
    pub fn devtools_session(&self) -> Option<crate::DevToolsSession> {
        self.engine.as_ref().filter(|_| self.engine_ready).and_then(Engine::session)
    }

    /// Whether a page is loading (or about to: an address is being probed).
    pub fn is_page_loading(&self) -> bool {
        self.loading
    }

    /// Draws a pointer where an agent clicked (CSS pixels of the page), for
    /// a moment.
    pub fn show_agent_pointer(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        self.agent_pointer = Some(((x, y), std::time::Instant::now()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AGENT_POINTER_FOR).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn render_agent_pointer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ((x, y), at) = self.agent_pointer?;
        if at.elapsed() >= AGENT_POINTER_FOR {
            return None;
        }
        let bounds = self.content_bounds.get();
        let layout = PageLayout::new((f32::from(bounds.size.width), f32::from(bounds.size.height)), self.viewport, self.zoom);
        let (left, top) = (layout.offset.0 + x * layout.factor, layout.offset.1 + y * layout.factor);
        let theme = cx.theme();
        Some(
            div()
                .absolute()
                .left(px(left - 2.))
                .top(px(top - 2.))
                .child(
                    h_flex()
                        .gap_1()
                        .items_start()
                        .child(Icon::new(IconName::MousePointer2).small().text_color(theme.primary))
                        .child(
                            div()
                                .mt_3()
                                .px_1()
                                .rounded(theme.radius)
                                .bg(theme.primary)
                                .text_xs()
                                .text_color(theme.primary_foreground)
                                .child("Agent"),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Shows the view small, as a mini player: no toolbar, and a page that
    /// fills the panel keeps its size, scaled down (Chrome; a system web view
    /// lays the page out at the small size).
    pub fn set_compact(&mut self, compact: bool, cx: &mut Context<Self>) {
        if self.compact == compact {
            return;
        }
        self.compact = compact;
        if compact {
            let size = self.content_bounds.get().size;
            let (width, height) = (f32::from(size.width) as u32, f32::from(size.height) as u32);
            if self.viewport == Viewport::Fill && width > 0 && height > 0 {
                self.compact_viewport = Some(self.viewport);
                self.set_viewport(Viewport::custom(width, height), cx);
            }
        } else if let Some(viewport) = self.compact_viewport.take() {
            self.set_viewport(viewport, cx);
        }
        cx.notify();
    }

    pub fn is_compact(&self) -> bool {
        self.compact
    }

    /// The annotation note's field, for an owner that adds dictation to it.
    pub fn annotation_note(&self) -> &Entity<InputState> {
        &self.note
    }

    /// Whether the page is being annotated.
    pub fn is_annotating(&self) -> bool {
        self.annotating
    }

    /// Starts annotating the page (Chrome): drags draw strokes or boxes over
    /// it, and "Add to message" sends a screenshot with them and the note
    /// as [`BrowserEvent::Captured`].
    pub fn start_annotating(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = &self.engine else { return };
        if !engine.captures() || !self.engine_ready || self.page != Page::Live {
            return;
        }
        if self.capture_mode != CaptureMode::None {
            engine.set_capture_mode(CaptureMode::None, window, cx);
        }
        self.annotating = true;
        self.marks.clear();
        self.drawing = None;
        self.note.update(cx, |note, cx| note.set_value("", window, cx));
        cx.notify();
    }

    /// Leaves annotating, dropping the marks.
    pub fn cancel_annotating(&mut self, cx: &mut Context<Self>) {
        self.annotating = false;
        self.marks.clear();
        self.drawing = None;
        cx.notify();
    }

    /// Picks what a drag draws.
    pub fn set_annotate_tool(&mut self, tool: crate::AnnotateTool, cx: &mut Context<Self>) {
        self.annotate_tool = tool;
        cx.notify();
    }

    /// Removes the last mark.
    pub fn undo_mark(&mut self, cx: &mut Context<Self>) {
        self.marks.pop();
        cx.notify();
    }

    /// Takes a screenshot, draws the marks onto it and reports it with the
    /// note; annotating ends.
    pub fn finish_annotating(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = &self.engine else { return };
        if self.marks.is_empty() && self.note.read(cx).value().trim().is_empty() {
            return;
        }
        let bounds = self.content_bounds.get();
        let layout = PageLayout::new((f32::from(bounds.size.width), f32::from(bounds.size.height)), self.viewport, self.zoom);
        let note = self.note.read(cx).value().to_string();
        self.annotation_pending = Some((std::mem::take(&mut self.marks), layout.drawn, note));
        self.annotating = false;
        self.drawing = None;
        engine.capture_view(cx);
        cx.notify();
    }

    /// A window position as a point on the drawn page.
    fn page_point(&self, position: Point<Pixels>) -> (f32, f32) {
        let bounds = self.content_bounds.get();
        let layout = PageLayout::new((f32::from(bounds.size.width), f32::from(bounds.size.height)), self.viewport, self.zoom);
        (
            f32::from(position.x - bounds.origin.x) - layout.offset.0,
            f32::from(position.y - bounds.origin.y) - layout.offset.1,
        )
    }

    fn annotate_down(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.page_point(position);
        self.drawing = Some(match self.annotate_tool {
            crate::AnnotateTool::Pen => crate::annotate::Mark::Stroke(vec![at]),
            crate::AnnotateTool::Box => crate::annotate::Mark::Box { from: at, to: at },
        });
        cx.notify();
    }

    fn annotate_move(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.page_point(position);
        match &mut self.drawing {
            Some(crate::annotate::Mark::Stroke(points)) => points.push(at),
            Some(crate::annotate::Mark::Box { to, .. }) => *to = at,
            None => return,
        }
        cx.notify();
    }

    fn annotate_up(&mut self, cx: &mut Context<Self>) {
        if let Some(mark) = self.drawing.take()
            && !mark.is_empty()
        {
            self.marks.push(mark);
        }
        cx.notify();
    }

    /// The marks over the page while annotating, and the bar with the tools,
    /// the note, Cancel and Add to message.
    fn render_annotation(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let ink = theme.danger;
        let bounds = self.content_bounds.get();
        let layout = PageLayout::new((f32::from(bounds.size.width), f32::from(bounds.size.height)), self.viewport, self.zoom);
        let marks: Vec<crate::annotate::Mark> = self.marks.iter().chain(self.drawing.iter()).cloned().collect();
        let offset = layout.offset;
        let tool = self.annotate_tool;
        let has_marks = !self.marks.is_empty();
        let ready = has_marks || !self.note.read(cx).value().trim().is_empty();
        let painter = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let at = |(x, y): (f32, f32)| point(bounds.origin.x + px(x + offset.0), bounds.origin.y + px(y + offset.1));
                for mark in &marks {
                    let mut path = PathBuilder::stroke(px(3.));
                    match mark {
                        crate::annotate::Mark::Stroke(points) => {
                            let Some(first) = points.first() else { continue };
                            path.move_to(at(*first));
                            for p in &points[1..] {
                                path.line_to(at(*p));
                            }
                        }
                        crate::annotate::Mark::Box { from, to } => {
                            path.move_to(at(*from));
                            path.line_to(at((to.0, from.1)));
                            path.line_to(at(*to));
                            path.line_to(at((from.0, to.1)));
                            path.line_to(at(*from));
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, ink);
                    }
                }
            },
        )
        .absolute()
        .size_full();
        let tool_button = |id: &'static str, icon: IconName, label: &'static str, this_tool: crate::AnnotateTool| {
            Button::new(id)
                .ghost()
                .small()
                .icon(icon)
                .selected(tool == this_tool)
                .tooltip(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_annotate_tool(this_tool, cx)))
        };
        let bar = h_flex()
            .id("browser-annotate-bar")
            .absolute()
            .top_2()
            .left_2()
            .right_2()
            .gap_1()
            .p_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(tool_button("browser-annotate-pen", IconName::PenLine, "Draw", crate::AnnotateTool::Pen))
            .child(tool_button("browser-annotate-box", IconName::SquareDashed, "Box a region", crate::AnnotateTool::Box))
            .child(
                Button::new("browser-annotate-undo")
                    .ghost()
                    .small()
                    .icon(IconName::Undo2)
                    .disabled(!has_marks)
                    .tooltip("Undo the last mark")
                    .on_click(cx.listener(|this, _, _, cx| this.undo_mark(cx))),
            )
            .child(div().flex_1().min_w_0().child(Input::new(&self.note).small()))
            .child(
                Button::new("browser-annotate-cancel")
                    .ghost()
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_annotating(cx))),
            )
            .child(
                Button::new("browser-annotate-add")
                    .primary()
                    .small()
                    .label("Add to message")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, _, cx| this.finish_annotating(cx))),
            );
        div()
            .id("browser-annotate")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .cursor(CursorStyle::Crosshair)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| this.annotate_down(event.position, cx)))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.annotate_move(event.position, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.annotate_up(cx)))
            .child(painter)
            .child(bar)
            .into_any_element()
    }

    /// Whether a screen recording is being made.
    pub fn is_recording(&self) -> bool {
        self.recording_since.is_some()
    }

    /// Starts recording the page with the pointer drawn (Chrome), or stops:
    /// the recording arrives as [`BrowserEvent::Captured`], an animated GIF
    /// of at most [`crate::recording::MAX_LENGTH`].
    pub fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = &self.engine else { return };
        if !engine.captures() || !self.engine_ready {
            return;
        }
        engine.set_recording(self.recording_since.is_none(), cx);
    }

    /// The page's icon, for a tab.
    pub fn favicon(&self) -> Option<&std::sync::Arc<Image>> {
        self.favicon.as_ref()
    }

    /// Whether the page plays sound (also while muted).
    pub fn is_audible(&self) -> bool {
        self.audible
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// Mutes or unmutes the page's sound: its audio and video elements and
    /// Web Audio. Kept across the page's navigations (not in WebView2).
    pub fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        if self.muted != muted {
            self.muted = muted;
            if let Some(engine) = &self.engine {
                engine.set_muted(muted, cx);
            }
            cx.emit(BrowserEvent::AudioChanged);
            cx.notify();
        }
    }

    /// Whether the page can be picked from and captured: only Chrome pages
    /// can. `None` before a page exists.
    pub fn captures(&self) -> Option<bool> {
        self.engine.as_ref().map(Engine::captures)
    }

    /// Whether a page is shown and finished loading.
    pub fn is_page_ready(&self) -> bool {
        self.engine.is_some() && self.engine_ready && self.page == Page::Live && !self.loading
    }

    /// What the pointer does over the page now.
    pub fn capture_mode(&self) -> CaptureMode {
        self.capture_mode
    }

    /// Starts or stops picking an element or selecting a region. Results
    /// arrive as [`BrowserEvent::Captured`]; Escape or a pick ends the mode.
    pub fn set_capture_mode(&mut self, mode: CaptureMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = &self.engine else { return };
        if !engine.captures() || !self.engine_ready {
            return;
        }
        engine.set_capture_mode(mode, window, cx);
    }

    /// Captures what the page shows now, as a [`BrowserEvent::Captured`]
    /// screenshot (Chrome only).
    pub fn capture_view(&mut self, cx: &mut Context<Self>) {
        if let Some(engine) = &self.engine
            && engine.captures()
            && self.engine_ready
        {
            engine.capture_view(cx);
        }
    }

    fn toggle_capture_mode(&mut self, mode: CaptureMode, window: &mut Window, cx: &mut Context<Self>) {
        let next = if self.capture_mode == mode { CaptureMode::None } else { mode };
        self.set_capture_mode(next, window, cx);
    }

    /// Opens the page's developer tools, or closes them where the platform
    /// can (macOS and Linux). On Windows they open in their own window.
    pub fn toggle_devtools(&mut self, cx: &mut Context<Self>) {
        if self.attach.is_some() {
            return;
        }
        if let Some(engine) = &self.engine {
            if engine.is_chrome() && self.devtools_open {
                cx.emit(BrowserEvent::DevToolsClosed);
                return;
            }
            if let Some(open) = engine.toggle_devtools(cx) {
                self.devtools_open = open;
                cx.notify();
            }
        }
    }

    /// The page's zoom (1 is 100%).
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Zooms the page, within [`crate::ZOOM_STEPS`]'s range.
    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let (min, max) = (crate::ZOOM_STEPS[0], crate::ZOOM_STEPS[crate::ZOOM_STEPS.len() - 1]);
        let zoom = if zoom.is_finite() { zoom.clamp(min, max) } else { 1. };
        if self.zoom != zoom {
            self.zoom = zoom;
            if let Some(engine) = &self.engine {
                engine.set_zoom(zoom, cx);
            }
            cx.notify();
        }
    }

    /// The colour scheme the page is told the system uses.
    pub fn appearance(&self) -> Appearance {
        self.appearance
    }

    /// Emulates a colour scheme (`prefers-color-scheme`), Chrome only.
    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        if self.appearance != appearance {
            self.appearance = appearance;
            if let Some(engine) = &self.engine {
                engine.set_appearance(appearance, cx);
            }
            cx.notify();
        }
    }

    /// The screen the page is laid out for.
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Lays the page out for a device's screen, or to fill the panel. Chrome
    /// emulates the device (its pixel ratio, touch and mobile layout) and
    /// scales it to fit; a system web view gets a box of the device's size.
    pub fn set_viewport(&mut self, viewport: Viewport, cx: &mut Context<Self>) {
        if self.viewport != viewport {
            self.viewport = viewport;
            if let Some(engine) = &self.engine {
                engine.set_viewport(viewport, cx);
            }
            cx.notify();
        }
    }

    /// Whether the find bar shows.
    pub fn is_finding(&self) -> bool {
        self.find_open
    }

    /// Opens the find bar and puts the keyboard in it.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.engine.as_ref().is_some_and(Engine::finds) {
            return;
        }
        self.find_open = true;
        self.find.update(cx, |find, cx| {
            find.focus(window, cx);
            find.select_all(window, cx);
        });
        cx.notify();
    }

    /// Closes the find bar and lets the match go.
    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find_open {
            return;
        }
        self.find_open = false;
        self.found = None;
        if let Some(engine) = &self.engine {
            engine.stop_finding(cx);
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Selects the next match of the find bar's text (or the previous one).
    pub fn find_next(&mut self, forward: bool, cx: &mut Context<Self>) {
        let query = self.find.read(cx).value().to_string();
        if let Some(engine) = &self.engine {
            engine.find(&query, forward, cx);
        }
    }

    fn on_find_event(&mut self, _: &Entity<InputState>, event: &InputEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event {
            // Searched as typed, from the top.
            InputEvent::Change => {
                if let Some(engine) = &self.engine {
                    engine.stop_finding(cx);
                }
                self.find_next(true, cx);
            }
            InputEvent::PressEnter { shift, .. } => self.find_next(!shift, cx),
            _ => {}
        }
    }

    /// Moves keyboard focus to the address field and selects its text.
    pub fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(engine) = &self.engine {
            engine.focus_parent();
        }
        self.address.update(cx, |address, cx| {
            address.focus(window, cx);
            address.select_all(window, cx);
        });
    }

    fn on_address_event(
        &mut self,
        address: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let InputEvent::PressEnter { .. } = event {
            let text = address.read(cx).value();
            match crate::resolve_address(&text, &crate::page_defaults(cx).search) {
                Ok(url) => {
                    // Show the address as it will load (`3000` becomes
                    // `http://localhost:3000/`), then hand the keyboard back.
                    let text = url.to_string();
                    address.update(cx, |address, cx| address.set_value(text, window, cx));
                    window.focus(&self.focus_handle, cx);
                    self.navigate(url, window, cx);
                    self.open_outside_if_needed(cx);
                }
                Err(error) => window.push_notification(Notification::warning(error.to_string()), cx),
            }
        }
    }

    fn probe_then_load(&mut self, url: Url, window: &mut Window, cx: &mut Context<Self>) {
        self.probe = cx.spawn_in(window, async move |this, cx| {
            let addresses = probe::addresses(&url);
            let mut first = true;
            loop {
                let candidates = addresses.clone();
                let listening = cx.background_spawn(async move { probe::is_listening(&candidates) }).await;
                let still_current = this
                    .update(cx, |this, cx| {
                        if this.url.as_ref() != Some(&url) {
                            return false;
                        }
                        if listening {
                            this.load(cx);
                        } else if first {
                            this.set_page(Page::Unreachable, cx);
                            this.set_loading(false, cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if listening || !still_current {
                    return;
                }
                first = false;
                cx.background_executor().timer(RETRY_INTERVAL).await;
            }
        });
    }

    /// Shows the current address in the web view, creating it if needed.
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.url.clone() else { return };
        self.set_page(Page::Live, cx);
        self.set_loading(true, cx);
        match &self.engine {
            Some(engine) => engine.navigate(&url, cx),
            // Created by the next render, which loads `url`.
            None => cx.notify(),
        }
    }

    fn needs_engine(&self) -> bool {
        self.engine.is_none() && self.visible && self.page == Page::Live && self.url.is_some()
    }

    fn create_engine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.engine_scheduled = false;
        if !self.needs_engine() {
            return;
        }
        let (events, mut received) = mpsc::unbounded();
        // A new channel per engine: events of a released one never arrive.
        self._engine_events = cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = received.next().await {
                if this.update_in(cx, |this, window, cx| this.apply(event, window, cx)).is_err() {
                    break;
                }
            }
        });
        self.engine_ready = false;
        let choice = match engine_choice(cx) {
            Ok(choice) => choice,
            Err(active) => {
                self._engine_events = Task::ready(());
                self.set_page(no_engine_page(&active).unwrap_or(Page::NeedsX11), cx);
                return;
            }
        };
        // An attached page is already where it is.
        let initial = if self.attach.is_some() { None } else { self.url.as_ref() };
        self.engine = Some(Engine::new(choice, initial, self.attach.clone(), events, window, cx));
        self.set_loading(true, cx);
    }

    fn release_engine(&mut self, cx: &mut Context<Self>) {
        if let Some(engine) = self.engine.take() {
            engine.release(cx);
        }
        self._engine_events = Task::ready(());
        self.engine_ready = false;
        self.can_go_back = false;
        self.can_go_forward = false;
        self.devtools_open = false;
        self.annotating = false;
        self.annotation_pending = None;
        self.recording_since = None;
        self._recording_clock = Task::ready(());
        self.find_open = false;
        self.found = None;
        if self.capture_mode != CaptureMode::None {
            self.capture_mode = CaptureMode::None;
            cx.emit(BrowserEvent::CaptureModeChanged(CaptureMode::None));
        }
    }

    fn apply(&mut self, event: EngineEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            EngineEvent::Ready => {
                self.engine_ready = true;
                if let Some(engine) = &self.engine {
                    if self.zoom != 1. {
                        engine.set_zoom(self.zoom, cx);
                    }
                    engine.set_appearance(self.appearance, cx);
                    engine.set_viewport(self.viewport, cx);
                }
                self.sync_page_visibility(cx);
            }
            EngineEvent::Unavailable(message) => {
                self.release_engine(cx);
                self.set_loading(false, cx);
                self.set_page(Page::Unavailable(message.into()), cx);
            }
            EngineEvent::NavigationStarted => self.set_loading(true, cx),
            EngineEvent::NavigationFinished(error) => {
                self.set_loading(false, cx);
                // The new document starts with its sound on.
                if self.muted
                    && let Some(engine) = &self.engine
                {
                    engine.set_muted(true, cx);
                }
                match error {
                    Some(NavigationError::CannotConnect) if self.url.as_ref().is_some_and(is_loopback) => {
                        // The server went away between the probe and the load.
                        if let Some(url) = self.url.clone() {
                            self.navigate(url, window, cx);
                        }
                    }
                    Some(error) => self.set_page(Page::Failed(error), cx),
                    None => {}
                }
            }
            EngineEvent::UrlChanged(text) => {
                if self.muted
                    && let Some(engine) = &self.engine
                {
                    engine.set_muted(true, cx);
                }
                if let Ok(url) = Url::parse(&text)
                    && self.url.as_ref() != Some(&url)
                    && url.as_str() != "about:blank"
                {
                    self.set_url(Some(url), window, cx);
                }
            }
            EngineEvent::TitleChanged(title) => {
                let title = title.trim();
                self.set_title((!title.is_empty()).then(|| SharedString::from(title.to_string())), cx);
            }
            EngineEvent::HistoryChanged { can_go_back, can_go_forward } => {
                self.can_go_back = can_go_back;
                self.can_go_forward = can_go_forward;
                cx.notify();
            }
            EngineEvent::NewWindowRequested(text) => {
                if let Ok(url) = Url::parse(&text) {
                    match new_window_target(self.url.as_ref(), &url) {
                        NewWindowTarget::InPlace => self.navigate(url, window, cx),
                        NewWindowTarget::System => cx.open_url(url.as_str()),
                    }
                }
            }
            // The page element reads the cursor; it only needs a repaint.
            EngineEvent::CursorChanged(_) => cx.notify(),
            EngineEvent::Crashed => {
                self.release_engine(cx);
                self.set_loading(false, cx);
                self.set_page(Page::Crashed, cx);
            }
            EngineEvent::PageFocused => {
                // GPUI's own focus leaves the address field, whose caret
                // would otherwise keep blinking while the page takes keys.
                if !self.focus_handle.is_focused(window) {
                    window.focus(&self.focus_handle, cx);
                }
            }
            EngineEvent::AddressFocusRequested => self.focus_address(window, cx),
            EngineEvent::CaptureModeChanged(mode) => {
                if self.capture_mode != mode {
                    self.capture_mode = mode;
                    cx.emit(BrowserEvent::CaptureModeChanged(mode));
                    cx.notify();
                }
            }
            EngineEvent::Captured(Capture::Screenshot(shot)) if self.annotation_pending.is_some() => {
                let Some((marks, drawn, note)) = self.annotation_pending.take() else { return };
                let png = shot.png_bytes();
                let url = self.url.clone();
                let composing =
                    cx.background_spawn(async move { crate::annotate::compose(&png, drawn, &marks, note) });
                cx.spawn(async move |this, cx| {
                    if let Some(annotation) = composing.await {
                        let _ = this.update(cx, |_, cx| {
                            cx.emit(BrowserEvent::Captured(Capture::Annotation(annotation.with_url(url))))
                        });
                    }
                })
                .detach();
            }
            EngineEvent::Captured(capture) => cx.emit(BrowserEvent::Captured(capture.with_url(self.url.clone()))),
            EngineEvent::Found { matches, active } => {
                self.found = (self.find_open && !self.find.read(cx).value().is_empty()).then_some((matches, active));
                cx.notify();
            }
            EngineEvent::FaviconChanged(bytes) => {
                self.favicon = bytes.and_then(crate::favicon::image);
                cx.emit(BrowserEvent::AudioChanged);
                cx.notify();
            }
            EngineEvent::RecordingChanged(recording) => {
                self.recording_since = recording.then(std::time::Instant::now);
                self._recording_clock = if recording {
                    cx.spawn(async move |this, cx| {
                        loop {
                            cx.background_executor().timer(Duration::from_secs(1)).await;
                            if this.update(cx, |_, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    })
                } else {
                    Task::ready(())
                };
                cx.notify();
            }
            EngineEvent::AudibleChanged(audible) => {
                if self.audible != audible {
                    self.audible = audible;
                    cx.emit(BrowserEvent::AudioChanged);
                    cx.notify();
                }
            }
            EngineEvent::DevToolsOpened(target) => {
                self.devtools_page = Some(target);
                self.devtools_open = true;
                cx.emit(BrowserEvent::DevToolsOpened);
                cx.notify();
            }
        }
    }

    fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            self.sync_page_visibility(cx);
            cx.notify();
        }
    }

    fn sync_page_visibility(&mut self, cx: &mut Context<Self>) {
        let shown = self.visible && matches!(self.page, Page::Live | Page::Probing);
        if let Some(engine) = &self.engine {
            engine.set_visible(shown, cx);
        }
    }

    fn set_url(&mut self, url: Option<Url>, window: &mut Window, cx: &mut Context<Self>) {
        if self.url == url {
            return;
        }
        // Another site: its icon comes with its load.
        if self.url.as_ref().map(Url::origin) != url.as_ref().map(Url::origin) {
            self.favicon = None;
        }
        self.url = url;
        let text = self.url.as_ref().map(Url::to_string).unwrap_or_default();
        // Leave what the user is typing alone.
        if !self.address.focus_handle(cx).is_focused(window) {
            self.address.update(cx, |address, cx| address.set_value(text, window, cx));
        }
        cx.emit(BrowserEvent::UrlChanged(self.url.clone()));
        cx.notify();
    }

    fn set_title(&mut self, title: Option<SharedString>, cx: &mut Context<Self>) {
        if self.title != title {
            self.title = title;
            cx.emit(BrowserEvent::TitleChanged(self.title.clone()));
        }
    }

    fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.loading != loading {
            self.loading = loading;
            cx.emit(BrowserEvent::LoadingChanged(loading));
            cx.notify();
        }
    }

    /// Back and Forward without history reports (Wry) stay available once a
    /// page is live; the page ignores them when there is nowhere to go.
    fn history_available(&self) -> (bool, bool) {
        if !matches!(self.page, Page::Live | Page::Probing) {
            return (false, false);
        }
        match &self.engine {
            Some(engine) if engine.tracks_history() => (self.can_go_back, self.can_go_forward),
            Some(_) => {
                let live = self.page == Page::Live;
                (live, live)
            }
            None => (false, false),
        }
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (can_go_back, can_go_forward) = self.history_available();
        let has_url = self.url.is_some();
        let has_page = self.engine.is_some() && self.engine_ready;
        let page_shown = has_page && self.page == Page::Live;
        // Before a page exists, what new pages will run on decides.
        let captures = match &self.engine {
            Some(engine) => engine.captures(),
            None => crate::active_engine(cx).is_chrome(),
        };
        let has_devtools = self.engine.as_ref().map(Engine::has_devtools).unwrap_or(!captures);
        let chrome_only = |label: &str| -> SharedString {
            if captures { label.to_owned().into() } else { format!("{label} (needs the Chrome engine)").into() }
        };

        let reload = if self.loading {
            Button::new("browser-stop")
                .icon(IconName::Close)
                .tooltip_with_action("Stop", &Stop, Some(KEY_CONTEXT))
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("browser-reload")
                .icon(IconName::RotateCw)
                .disabled(!has_url)
                .tooltip_with_action("Reload", &Reload, Some(KEY_CONTEXT))
                .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)))
        };

        h_flex()
            .relative()
            .flex_none()
            .w_full()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("browser-back")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowLeft)
                    .disabled(!can_go_back)
                    .tooltip_with_action("Back", &Back, Some(KEY_CONTEXT))
                    .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
            )
            .child(
                Button::new("browser-forward")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowRight)
                    .disabled(!can_go_forward)
                    .tooltip_with_action("Forward", &Forward, Some(KEY_CONTEXT))
                    .on_click(cx.listener(|this, _, _, cx| this.forward(cx))),
            )
            .child(reload.ghost().small())
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.address)
                        .small()
                        .prefix(Icon::new(IconName::Globe).xsmall().text_color(theme.muted_foreground)),
                ),
            )
            .child(
                Button::new("browser-open-external")
                    .ghost()
                    .small()
                    .icon(IconName::ExternalLink)
                    .disabled(!has_url)
                    .tooltip_with_action("Open in system browser", &OpenInSystemBrowser, Some(KEY_CONTEXT))
                    .on_click(cx.listener(|this, _, _, cx| this.open_in_system_browser(cx))),
            )
            .child(
                Button::new("browser-pick-element")
                    .ghost()
                    .small()
                    .icon(IconName::SquareDashedMousePointer)
                    .selected(self.capture_mode == CaptureMode::Element)
                    .disabled(!(page_shown && captures))
                    .tooltip_with_action(chrome_only("Pick element"), &PickElement, Some(KEY_CONTEXT))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_capture_mode(CaptureMode::Element, window, cx)
                    })),
            )
            .child(
                Button::new("browser-capture")
                    .ghost()
                    .small()
                    .icon(IconName::Crop)
                    .selected(self.capture_mode == CaptureMode::Region)
                    .disabled(!(page_shown && captures))
                    .tooltip_with_action(chrome_only("Add screenshot"), &CaptureRegion, Some(KEY_CONTEXT))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_capture_mode(CaptureMode::Region, window, cx)
                    })),
            )
            .child(
                Button::new("browser-annotate")
                    .ghost()
                    .small()
                    .icon(IconName::PenLine)
                    .selected(self.annotating)
                    .disabled(!(page_shown && captures))
                    .tooltip(chrome_only("Annotate the page"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.annotating {
                            this.cancel_annotating(cx);
                        } else {
                            this.start_annotating(window, cx);
                        }
                    })),
            )
            .child(match self.recording_since {
                Some(since) => Button::new("browser-record")
                    .ghost()
                    .small()
                    .icon(IconName::CircleStop)
                    .label(elapsed_label(since.elapsed()))
                    .text_color(theme.danger)
                    .tooltip_with_action("Stop recording and attach it", &ToggleRecording, Some(KEY_CONTEXT))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_recording(cx))),
                None => Button::new("browser-record")
                    .ghost()
                    .small()
                    .icon(IconName::Video)
                    .disabled(!(page_shown && captures))
                    .tooltip_with_action(chrome_only("Record the page"), &ToggleRecording, Some(KEY_CONTEXT))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_recording(cx))),
            })
            .when(self.zoom != 1., |toolbar| {
                toolbar.child(
                    Button::new("browser-zoom")
                        .ghost()
                        .xsmall()
                        .label(zoom_label(self.zoom))
                        .tooltip_with_action("Actual size", &ResetPageZoom, Some(KEY_CONTEXT))
                        .on_click(cx.listener(|this, _, _, cx| this.set_zoom(1., cx))),
                )
            })
            .child(self.render_more_menu(cx))
            .when(has_devtools, |toolbar| {
                toolbar.child(
                    Button::new("browser-devtools")
                        .ghost()
                        .small()
                        .icon(IconName::Inspector)
                        .selected(self.devtools_open)
                        .disabled(!has_page)
                        .tooltip_with_action("Developer tools", &ToggleDevTools, Some(KEY_CONTEXT))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_devtools(cx))),
                )
            })
            .when(self.loading, |toolbar| {
                toolbar.child(
                    div().absolute().left_0().right_0().bottom_0().child(
                        Progress::new("browser-loading")
                            .loading(true)
                            .h_0p5()
                            .rounded_none()
                            .accessibility_label("Loading"),
                    ),
                )
            })
    }

    /// The page's options: find, zoom, colour scheme and device.
    fn render_more_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let has_page = self.engine.is_some() && self.engine_ready && self.page == Page::Live;
        let finds = has_page && self.engine.as_ref().is_some_and(Engine::finds);
        let has_engine = self.engine.is_some() && self.engine_ready;
        let muted = self.muted;
        // Before a page exists, what new pages will run on decides.
        let (zooms, emulates) = match &self.engine {
            Some(engine) => (engine.zooms(), engine.emulates()),
            None => (!cfg!(windows), crate::active_engine(cx).is_chrome()),
        };
        let (zoom, appearance, viewport) = (self.zoom, self.appearance, self.viewport);
        Button::new("browser-more")
            .ghost()
            .small()
            .icon(IconName::EllipsisVertical)
            .tooltip("Page options")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                let on = |f: fn(&mut BrowserView, &mut Window, &mut Context<BrowserView>)| {
                    let this = this.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |view, cx| f(view, window, cx));
                    }
                };
                let set = |this: &WeakEntity<BrowserView>, f: ViewEdit| {
                    let this = this.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |view, cx| f(view, cx));
                    }
                };
                let menu = menu
                    .item(
                        PopupMenuItem::new("Find on page…")
                            .icon(IconName::Search)
                            .action(Box::new(FindInPage))
                            .disabled(!finds)
                            .on_click(on(|view, window, cx| view.open_find(window, cx))),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new("Hard reload")
                            .action(Box::new(HardReload))
                            .disabled(!has_page)
                            .on_click(on(|view, window, cx| view.hard_reload(window, cx))),
                    )
                    .item(
                        PopupMenuItem::new("Clear cache")
                            .disabled(!has_engine)
                            .on_click(on(|view, window, cx| view.clear_data(ClearData::Cache, window, cx))),
                    )
                    .item(
                        PopupMenuItem::new("Clear cookies")
                            .disabled(!has_engine)
                            .on_click(on(|view, window, cx| view.clear_data(ClearData::Cookies, window, cx))),
                    )
                    .item(
                        PopupMenuItem::new(if muted { "Unmute tab" } else { "Mute tab" })
                            .icon(if muted { IconName::VolumeX } else { IconName::Volume2 })
                            .on_click(set(&this, Box::new(move |view, cx| view.set_muted(!muted, cx)))),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new("Zoom in")
                            .action(Box::new(ZoomInPage))
                            .disabled(!zooms)
                            .on_click(set(&this, Box::new(|view, cx| view.set_zoom(step_zoom(view.zoom, true), cx)))),
                    )
                    .item(
                        PopupMenuItem::new("Zoom out")
                            .action(Box::new(ZoomOutPage))
                            .disabled(!zooms)
                            .on_click(set(&this, Box::new(|view, cx| view.set_zoom(step_zoom(view.zoom, false), cx)))),
                    )
                    .item(
                        PopupMenuItem::new(format!("Actual size ({})", zoom_label(zoom)))
                            .action(Box::new(ResetPageZoom))
                            .disabled(!zooms || zoom == 1.)
                            .on_click(set(&this, Box::new(|view, cx| view.set_zoom(1., cx)))),
                    )
                    .separator();
                let weak = this.clone();
                let menu = menu.submenu("Appearance", window, cx, move |mut menu, _, _| {
                    for option in Appearance::ALL {
                        let label = if emulates || option == Appearance::System {
                            option.label().to_owned()
                        } else {
                            format!("{} (needs Chrome)", option.label())
                        };
                        menu = menu.item(
                            PopupMenuItem::new(label)
                                .checked(appearance == option)
                                .disabled(!emulates && option != Appearance::System)
                                .on_click(set(&weak, Box::new(move |view, cx| view.set_appearance(option, cx)))),
                        );
                    }
                    menu
                });
                let weak = this.clone();
                menu.submenu("Viewport", window, cx, move |mut menu, _, _| {
                    menu = menu.item(
                        PopupMenuItem::new("Fill the panel")
                            .checked(viewport == Viewport::Fill)
                            .on_click(set(&weak, Box::new(|view, cx| view.set_viewport(Viewport::Fill, cx)))),
                    );
                    menu = menu.item(
                        PopupMenuItem::new("Freeform")
                            .checked(viewport.is_custom())
                            .on_click(set(&weak, Box::new(|view, cx| view.start_freeform(cx)))),
                    );
                    menu = menu.separator();
                    for device in DEVICES {
                        let chosen = Viewport::Device { device, landscape: viewport.is_landscape() };
                        menu = menu.item(
                            PopupMenuItem::new(format!("{} · {}×{}", device.label, device.width, device.height))
                                .checked(viewport.device() == Some(device))
                                .on_click(set(&weak, Box::new(move |view, cx| view.set_viewport(chosen, cx)))),
                        );
                    }
                    menu.separator().item(
                        PopupMenuItem::new("Rotate")
                            .disabled(viewport == Viewport::Fill)
                            .on_click(set(&weak, Box::new(|view, cx| view.set_viewport(view.viewport.rotated(), cx)))),
                    )
                })
            })
    }

    /// Switches to a freeform viewport, at the size the page has now.
    pub fn start_freeform(&mut self, cx: &mut Context<Self>) {
        if self.viewport.is_custom() {
            return;
        }
        let size = self.content_bounds.get().size;
        let (width, height) = self.viewport.size().unwrap_or((
            (f32::from(size.width) * 0.8).round() as u32,
            (f32::from(size.height) * 0.8).round() as u32,
        ));
        self.set_viewport(Viewport::custom(width, height), cx);
    }

    /// Drags a freeform page's right edge, bottom edge or corner.
    fn render_freeform_handles(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Viewport::Custom { width, height } = self.viewport else { return None };
        let bounds = self.content_bounds.get();
        let panel = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        if panel.0 < 1. || panel.1 < 1. {
            return None;
        }
        let layout = PageLayout::new(panel, self.viewport, self.zoom);
        let (x, y) = layout.offset;
        let (w, h) = layout.drawn;
        let theme = cx.theme();
        let grip = px(HANDLE);
        let handle = |id: &'static str, edge: FreeformEdge| {
            div()
                .id(id)
                .absolute()
                .bg(theme.border)
                .hover(|h| h.bg(theme.primary))
                .when(self.freeform_drag.is_some_and(|d| d.edge == edge), |h| h.bg(theme.primary))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.freeform_drag = Some(FreeformDrag { edge, from: event.position, size: (width, height) });
                        cx.notify();
                    }),
                )
        };
        let label = format!("{width} × {height}");
        Some(
            div()
                .absolute()
                .size_full()
                .top_0()
                .left_0()
                .child(
                    handle("browser-freeform-right", FreeformEdge::Right)
                        .left(px(x + w))
                        .top(px(y))
                        .w(grip)
                        .h(px(h))
                        .cursor(CursorStyle::ResizeLeftRight),
                )
                .child(
                    handle("browser-freeform-bottom", FreeformEdge::Bottom)
                        .left(px(x))
                        .top(px(y + h))
                        .w(px(w))
                        .h(grip)
                        .cursor(CursorStyle::ResizeUpDown),
                )
                .child(
                    handle("browser-freeform-corner", FreeformEdge::Corner)
                        .left(px(x + w))
                        .top(px(y + h))
                        .size(grip)
                        .cursor(CursorStyle::ResizeUpLeftDownRight),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px((y + h + HANDLE + 2.).min(panel.1 - 20.)))
                        .px_1()
                        .rounded(theme.radius)
                        .bg(theme.secondary)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .into_any_element(),
        )
    }

    /// Follows a freeform drag: the page grows or shrinks with the pointer,
    /// never past the panel.
    fn drag_freeform(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.freeform_drag else { return };
        let panel = self.content_bounds.get().size;
        let max = (
            (f32::from(panel.width) - HANDLE - 2.).max(Viewport::MIN_CUSTOM as f32) as u32,
            (f32::from(panel.height) - HANDLE - 22.).max(Viewport::MIN_CUSTOM as f32) as u32,
        );
        let (width, height) = freeform_size(drag, position, max);
        self.set_viewport(Viewport::custom(width, height), cx);
    }

    /// The find bar, under the toolbar.
    fn render_find_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let status = match self.found {
            Some((0, _)) => "No matches".to_owned(),
            Some((matches, active)) => format!("{active} of {matches}"),
            None => String::new(),
        };
        let has_matches = self.found.is_some_and(|(m, _)| m > 0);
        h_flex()
            .flex_none()
            .w_full()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div().key_context(FIND_CONTEXT).flex_1().min_w_0().max_w_80().child(
                    Input::new(&self.find)
                        .small()
                        .prefix(Icon::new(IconName::Search).xsmall().text_color(theme.muted_foreground)),
                ),
            )
            .child(div().min_w_20().text_xs().text_color(theme.muted_foreground).child(status))
            .child(
                Button::new("browser-find-previous")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronUp)
                    .disabled(!has_matches)
                    .tooltip("Previous match (Shift+Enter)")
                    .on_click(cx.listener(|this, _, _, cx| this.find_next(false, cx))),
            )
            .child(
                Button::new("browser-find-next")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronDown)
                    .disabled(!has_matches)
                    .tooltip("Next match (Enter)")
                    .on_click(cx.listener(|this, _, _, cx| this.find_next(true, cx))),
            )
            .child(
                Button::new("browser-find-close")
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip_with_action("Close", &CloseFind, Some(FIND_CONTEXT))
                    .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
            )
    }

    /// A system web view's page in a device-sized box: centered, and no
    /// bigger than the panel (only Chrome can scale a page down to fit).
    fn device_box(&self, page: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let Some((width, height)) = self.viewport.size() else { return page };
        let muted = cx.theme().muted;
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(muted)
            .child(div().w(px(width as f32)).h(px(height as f32)).max_w_full().max_h_full().child(page))
            .into_any_element()
    }

    fn render_content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let host = self.url.as_ref().map(host_label).unwrap_or_default();
        match &self.page {
            Page::Live | Page::Probing => match &self.engine {
                Some(engine) => div()
                    .relative()
                    .size_full()
                    .child({
                        let cell = self.content_bounds.clone();
                        canvas(move |bounds, _, _| cell.set(bounds), |_, _, _, _| {}).absolute().size_full()
                    })
                    .child(if engine.emulates() { engine.page() } else { self.device_box(engine.page(), cx) })
                    .when_some(self.render_freeform_handles(cx).filter(|_| !self.compact), |page, handles| {
                        page.child(handles)
                    })
                    .when(self.annotating, |page| page.child(self.render_annotation(cx)))
                    .when_some(self.render_agent_pointer(cx), |page, pointer| page.child(pointer))
                    .when(self.capture_mode != CaptureMode::None, |page| {
                        page.child(self.render_capture_hint(cx))
                    })
                    .into_any_element(),
                None => div().into_any_element(),
            },
            Page::Blank => self.render_blank(cx).into_any_element(),
            Page::Unreachable => EmptyState::new(IconName::Network, format!("Nothing is listening on {host}"))
                .description(
                    "Start your dev server, then reload. The preview also opens by itself once the server answers.",
                )
                .action(self.reload_button(cx))
                .when_some(self.render_servers(cx), |state, list| state.child(list))
                .into_any_element(),
            Page::Failed(error) => EmptyState::new(IconName::TriangleAlert, format!("Couldn’t open {host}"))
                .description(error.message())
                .action(self.reload_button(cx))
                .action(self.open_external_button(cx))
                .into_any_element(),
            Page::Crashed => EmptyState::new(IconName::TriangleAlert, "The page stopped unexpectedly")
                .description("Its browser process exited. Reload to start it again.")
                .action(self.reload_button(cx))
                .into_any_element(),
            Page::Unavailable(message) => EmptyState::new(IconName::CircleAlert, "The preview couldn’t start")
                .description(message.clone())
                .when(self.url.is_some(), |state| state.action(self.open_external_button(cx)))
                .into_any_element(),
            Page::NeedsX11 => self.render_needs_x11(cx).into_any_element(),
            Page::ChromeMissing => EmptyState::new(IconName::Globe, "No Chrome to show the page")
                .description(
                    "The preview is set to use Chrome, and no Google Chrome, Chromium, Brave or Edge is installed. \
                     Install one, or choose another engine in Settings.",
                )
                .when(self.url.is_some(), |state| state.action(self.open_external_button(cx)))
                .into_any_element(),
        }
    }

    /// What a click does while picking or capturing, over the page.
    fn render_capture_hint(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let text = match self.capture_mode {
            CaptureMode::Element => "Click an element to add it to the message",
            _ => "Drag to select a region, or click to capture the whole view",
        };
        // At the bottom: page headers and the element highlight's label are at the top.
        h_flex()
            .absolute()
            .bottom_3()
            .left_0()
            .right_0()
            .justify_center()
            .child(
                h_flex()
                    .id("browser-capture-hint")
                    // A click on the hint or its Cancel must not reach the
                    // page under it: that would pick or capture.
                    .occlude()
                    .gap_2()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .rounded(theme.radius_lg)
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_md()
                    .text_sm()
                    .text_color(theme.popover_foreground)
                    .child(text)
                    .child(
                        Button::new("browser-capture-cancel")
                            .ghost()
                            .xsmall()
                            .label("Cancel")
                            .tooltip("Esc")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_capture_mode(CaptureMode::None, window, cx)
                            })),
                    ),
            )
    }

    /// Wayland with the system web view (no Chrome, or it was chosen): say
    /// why there is no page, and what works instead.
    fn render_needs_x11(&self, cx: &mut Context<Self>) -> EmptyState {
        let (title, description) = match (crate::chrome_browser().is_some(), self.offer_x11) {
            (true, true) => (
                "The preview needs X11",
                "The preview is set to the system web view, which needs X11. Choose Automatic or Chrome in Settings, open this page in your browser, or switch Orbit to X11, which restarts it.",
            ),
            (true, false) => (
                "The preview needs X11",
                "The preview is set to the system web view, which needs X11. Choose Automatic or Chrome in Settings, or open this page in your browser.",
            ),
            (false, true) => (
                "The preview needs Chrome or X11",
                "On Wayland, pages are shown with Google Chrome or Chromium, and none is installed (the system web view needs X11). Install one, open this page in your browser, or switch Orbit to X11, which restarts it.",
            ),
            (false, false) => (
                "The preview needs Chrome or X11",
                "On Wayland, pages are shown with Google Chrome or Chromium, and none is installed (the system web view needs X11). Install one, or open this page in your browser.",
            ),
        };
        EmptyState::new(IconName::Globe, title)
            .description(description)
            .action(
                Button::new("browser-open-system")
                    .small()
                    .primary()
                    .icon(IconName::ExternalLink)
                    .label("Open in browser")
                    .on_click(cx.listener(|this, _, _, cx| this.open_in_system_browser(cx))),
            )
            .when(self.offer_x11, |state| {
                state.action(
                    Button::new("browser-switch-x11")
                        .small()
                        .outline()
                        .label("Switch to X11 and restart")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(BrowserEvent::SwitchToX11))),
                )
            })
    }

    fn render_blank(&self, cx: &mut Context<Self>) -> EmptyState {
        let description = if crate::embeds_pages(cx) {
            "Enter an address or a dev server’s port, such as 3000."
        } else {
            "Enter an address or a dev server’s port, such as 3000. It opens in your browser: no engine here can show it."
        };
        let state = EmptyState::new(IconName::Globe, "No page open").description(description);
        let lists: Vec<AnyElement> = [self.render_servers(cx), self.render_recent(cx)].into_iter().flatten().collect();
        let state = if lists.is_empty() {
            state
        } else {
            state.child(v_flex().w_full().items_center().gap_4().children(lists).into_any_element())
        };
        // Addresses already listed as servers aren't offered twice.
        let listed = |url: &Url| self.servers.iter().any(|s| s.url.port_or_known_default() == url.port_or_known_default() && is_loopback(url));
        self.suggestions.iter().filter(|url| !listed(url)).fold(state, |state, url| {
            let target = url.clone();
            state.action(
                Button::new(SharedString::from(format!("browser-suggestion-{url}")))
                    .outline()
                    .small()
                    .icon(IconName::Network)
                    .label(host_label(url))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.navigate(target.clone(), window, cx);
                        this.open_outside_if_needed(cx);
                    })),
            )
        })
    }

    /// The local servers, one row each: the address and who runs it, Open,
    /// and Stop for one the owner can stop.
    fn render_servers(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.servers.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let rows = self.servers.iter().map(|server| {
            let id = SharedString::from(format!("browser-server-{}", server.url));
            let open = server.url.clone();
            let stop = server.url.clone();
            h_flex()
                .id(id.clone())
                .w_full()
                .gap_2()
                .pl_2()
                .pr_1()
                .py_1()
                .rounded(theme.radius)
                .hover(|row| row.bg(theme.list_hover))
                .child(Icon::new(IconName::Network).small().text_color(theme.muted_foreground))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(host_label(&server.url)))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(server.detail.clone())),
                )
                .child(
                    Button::new(SharedString::from(format!("{id}-open")))
                        .outline()
                        .xsmall()
                        .label("Open")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.navigate(open.clone(), window, cx);
                            this.open_outside_if_needed(cx);
                        })),
                )
                .when(server.stoppable, |row| {
                    row.child(
                        Button::new(SharedString::from(format!("{id}-stop")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::CircleStop)
                            .tooltip(format!("Stop the server on {}", host_label(&server.url)))
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(BrowserEvent::StopServer(stop.clone())))),
                    )
                })
        });
        Some(
            v_flex()
                .w_full()
                .max_w_96()
                .gap_0p5()
                .child(div().px_2().pb_1().text_xs().text_color(theme.muted_foreground).child("Running on this computer"))
                .children(rows)
                .into_any_element(),
        )
    }

    /// Addresses opened lately, at most [`MAX_RECENT_SHOWN`]: Open, and
    /// Remove from the list. Those offered as servers aren't repeated.
    fn render_recent(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let shown: Vec<&Url> = self
            .recent
            .iter()
            .filter(|url| !self.servers.iter().any(|s| &s.url == *url))
            .take(MAX_RECENT_SHOWN)
            .collect();
        if shown.is_empty() {
            return None;
        }
        let rows = shown.into_iter().map(|url| {
            let id = SharedString::from(format!("browser-recent-{url}"));
            let (open, forget) = (url.clone(), url.clone());
            h_flex()
                .id(id.clone())
                .w_full()
                .gap_2()
                .pl_2()
                .pr_1()
                .py_0p5()
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|row| row.bg(theme.list_hover))
                .child(Icon::new(IconName::Clock).small().text_color(theme.muted_foreground))
                .child(div().flex_1().min_w_0().text_sm().truncate().child(recent_label(url)))
                .child(
                    Button::new(SharedString::from(format!("{id}-forget")))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Remove from recent")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(BrowserEvent::ForgetRecent(forget.clone()));
                        })),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.navigate(open.clone(), window, cx);
                    this.open_outside_if_needed(cx);
                }))
        });
        Some(
            v_flex()
                .w_full()
                .max_w_96()
                .gap_0p5()
                .child(div().px_2().pb_1().text_xs().text_color(theme.muted_foreground).child("Recently opened"))
                .children(rows)
                .into_any_element(),
        )
    }

    fn reload_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("browser-retry")
            .small()
            .icon(IconName::RotateCw)
            .label("Reload")
            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)))
    }

    fn open_external_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("browser-retry-external")
            .small()
            .outline()
            .icon(IconName::ExternalLink)
            .label("Open in system browser")
            .on_click(cx.listener(|this, _, _, cx| this.open_in_system_browser(cx)))
    }
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_engine() && !self.engine_scheduled {
            // First shown with an address: create the web view after this frame.
            self.engine_scheduled = true;
            cx.defer_in(window, |this, window, cx| this.create_engine(window, cx));
        }
        let background = cx.theme().background;
        v_flex()
            .id("browser-view")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(background)
            .on_action(cx.listener(|this, _: &Back, _, cx| this.back(cx)))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.forward(cx)))
            .on_action(cx.listener(|this, _: &Reload, window, cx| this.reload(window, cx)))
            .on_action(cx.listener(|this, _: &HardReload, window, cx| this.hard_reload(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleRecording, _, cx| this.toggle_recording(cx)))
            .when(self.freeform_drag.is_some(), |view| {
                view.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.drag_freeform(event.position, cx);
                    } else {
                        this.freeform_drag = None;
                        cx.notify();
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.freeform_drag = None;
                        cx.notify();
                    }),
                )
            })
            .on_action(cx.listener(|this, _: &Stop, _, cx| this.stop(cx)))
            .on_action(cx.listener(|this, _: &FocusAddress, window, cx| this.focus_address(window, cx)))
            .on_action(cx.listener(|this, _: &OpenInSystemBrowser, _, cx| this.open_in_system_browser(cx)))
            .on_action(cx.listener(|this, _: &ToggleDevTools, _, cx| this.toggle_devtools(cx)))
            .on_action(cx.listener(|this, _: &PickElement, window, cx| {
                this.toggle_capture_mode(CaptureMode::Element, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CaptureRegion, window, cx| {
                this.toggle_capture_mode(CaptureMode::Region, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FindInPage, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)))
            .on_action(cx.listener(|this, _: &ZoomInPage, _, cx| this.set_zoom(step_zoom(this.zoom, true), cx)))
            .on_action(cx.listener(|this, _: &ZoomOutPage, _, cx| this.set_zoom(step_zoom(this.zoom, false), cx)))
            .on_action(cx.listener(|this, _: &ResetPageZoom, _, cx| this.set_zoom(1., cx)))
            .when(!self.compact, |view| view.child(self.render_toolbar(cx)))
            .when(self.find_open && !self.compact, |view| view.child(self.render_find_bar(cx)))
            .child(div().relative().flex_1().min_h_0().w_full().child(self.render_content(cx)))
    }
}

/// How long the pointer stays where an agent clicked.
const AGENT_POINTER_FOR: Duration = Duration::from_millis(1500);

/// A recording's elapsed time, as `0:07`.
fn elapsed_label(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// Recently opened addresses the empty page lists at most.
const MAX_RECENT_SHOWN: usize = 6;

/// An address as the recent list shows it: host, port and path, without
/// the scheme of a web page.
fn recent_label(url: &Url) -> String {
    let path = url.path().trim_end_matches('/');
    let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
    format!("{}{path}{query}", host_label(url))
}

/// How wide a freeform page's drag handles are, in window pixels.
const HANDLE: f32 = 6.;

/// Which part of a freeform page is dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FreeformEdge {
    Right,
    Bottom,
    Corner,
}

/// A freeform drag: the edge, where the pointer pressed, and the page's
/// CSS size then.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FreeformDrag {
    edge: FreeformEdge,
    from: Point<Pixels>,
    size: (u32, u32),
}

/// The size a freeform drag gives with the pointer at `to`, no bigger than
/// `max`. The page is drawn at its CSS size while it fits, so a window
/// pixel is a CSS pixel.
fn freeform_size(drag: FreeformDrag, to: Point<Pixels>, max: (u32, u32)) -> (u32, u32) {
    let dx = f32::from(to.x - drag.from.x);
    let dy = f32::from(to.y - drag.from.y);
    let grow = |size: u32, by: f32, limit: u32| (size as f32 + by).round().clamp(0., limit as f32) as u32;
    let (width, height) = drag.size;
    match drag.edge {
        FreeformEdge::Right => (grow(width, dx, max.0), height.min(max.1)),
        FreeformEdge::Bottom => (width.min(max.0), grow(height, dy, max.1)),
        FreeformEdge::Corner => (grow(width, dx, max.0), grow(height, dy, max.1)),
    }
}

/// The centered message that replaces the page: what happened, and what to do.
#[derive(IntoElement)]
struct EmptyState {
    icon: IconName,
    title: SharedString,
    description: Option<SharedString>,
    actions: Vec<Button>,
    /// Under the actions, such as the local servers.
    extra: Option<AnyElement>,
}

impl EmptyState {
    fn new(icon: IconName, title: impl Into<SharedString>) -> Self {
        Self { icon, title: title.into(), description: None, actions: Vec::new(), extra: None }
    }

    fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    fn action(mut self, action: Button) -> Self {
        self.actions.push(action);
        self
    }

    fn child(mut self, extra: AnyElement) -> Self {
        self.extra = Some(extra);
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .p_8()
            .child(Icon::new(self.icon).large().text_color(theme.muted_foreground))
            .child(
                v_flex()
                    .items_center()
                    .gap_1()
                    .max_w_96()
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_center().child(self.title))
                    .when_some(self.description, |this, description| {
                        this.child(div().text_sm().text_center().text_color(theme.muted_foreground).child(description))
                    }),
            )
            .when(!self.actions.is_empty(), |this| {
                this.child(h_flex().flex_wrap().justify_center().gap_2().children(self.actions))
            })
            .when_some(self.extra, |this, extra| this.child(extra))
    }
}

/// What the view shows instead of a page when no engine can show one.
fn no_engine_page(active: &ActiveEngine) -> Option<Page> {
    match active {
        ActiveEngine::Chrome { .. } | ActiveEngine::SystemWebView => None,
        ActiveEngine::ChromeMissing => Some(Page::ChromeMissing),
        ActiveEngine::NeedsX11 => Some(Page::NeedsX11),
    }
}

/// A change a page-options menu item makes to the view.
type ViewEdit = Box<dyn Fn(&mut BrowserView, &mut Context<BrowserView>)>;

#[cfg(test)]
mod tests {
    use super::{BrowserView, FreeformDrag, FreeformEdge, Viewport, freeform_size};
    use gpui_kit::{AppContext as _, TestAppContext, WindowOptions, point, px};

    #[gpui_kit::test]
    fn drags_draw_strokes_and_boxes_and_clicks_draw_nothing(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |window, cx| cx.new(|cx| BrowserView::new(window, cx))).unwrap()
        });
        window
            .update(cx, |view, _, cx| {
                // Without a Chrome page there is nothing to annotate.
                assert!(!view.is_annotating());
                view.annotating = true;
                view.annotate_down(point(px(10.), px(10.)), cx);
                view.annotate_move(point(px(40.), px(30.)), cx);
                view.annotate_up(cx);
                view.set_annotate_tool(crate::AnnotateTool::Box, cx);
                view.annotate_down(point(px(50.), px(50.)), cx);
                view.annotate_up(cx);
                assert_eq!(view.marks.len(), 1, "a click is not a box");
                view.annotate_down(point(px(50.), px(50.)), cx);
                view.annotate_move(point(px(90.), px(80.)), cx);
                view.annotate_up(cx);
                assert!(matches!(view.marks[1], crate::annotate::Mark::Box { from: (50., 50.), to: (90., 80.) }));
                view.undo_mark(cx);
                assert_eq!(view.marks.len(), 1);
                view.cancel_annotating(cx);
                assert!(view.marks.is_empty() && !view.is_annotating());
            })
            .unwrap();
    }

    #[test]
    fn recording_time_reads_as_minutes_and_seconds() {
        assert_eq!(super::elapsed_label(std::time::Duration::from_secs(7)), "0:07");
        assert_eq!(super::elapsed_label(std::time::Duration::from_secs(61)), "1:01");
    }

    #[test]
    fn recent_addresses_read_as_host_and_path() {
        let url = |s: &str| super::Url::parse(s).unwrap();
        assert_eq!(super::recent_label(&url("http://localhost:3000/")), "localhost:3000");
        assert_eq!(super::recent_label(&url("https://example.com/docs/?q=1")), "example.com/docs?q=1");
    }

    #[test]
    fn freeform_drags_follow_the_pointer_within_the_panel() {
        let drag = |edge| FreeformDrag { edge, from: point(px(100.), px(100.)), size: (400, 300) };
        let to = point(px(150.), px(80.));
        assert_eq!(freeform_size(drag(FreeformEdge::Right), to, (2000, 2000)), (450, 300));
        assert_eq!(freeform_size(drag(FreeformEdge::Bottom), to, (2000, 2000)), (400, 280));
        assert_eq!(freeform_size(drag(FreeformEdge::Corner), to, (2000, 2000)), (450, 280));
        // Never past the panel.
        assert_eq!(freeform_size(drag(FreeformEdge::Corner), point(px(900.), px(900.)), (500, 420)), (500, 420));
    }

    #[gpui_kit::test]
    fn freeform_starts_at_the_device_size_and_hard_reload_without_a_page_reloads(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |window, cx| cx.new(|cx| BrowserView::new(window, cx))).unwrap()
        });
        window
            .update(cx, |view, _, cx| {
                view.set_viewport(Viewport::from_key("iphone-se", false), cx);
                view.start_freeform(cx);
                assert_eq!(view.viewport(), Viewport::custom(375, 667));
                // Already freeform: the size stays.
                view.start_freeform(cx);
                assert_eq!(view.viewport().size(), Some((375, 667)));
            })
            .unwrap();
        // Without a page, a hard reload is a reload: nothing to do, no panic.
        window.update(cx, |view, window, cx| view.hard_reload(window, cx)).unwrap();
    }
}
