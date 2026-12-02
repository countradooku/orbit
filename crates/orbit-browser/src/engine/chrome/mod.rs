//! The Chrome engine: the Chromium browser installed on the computer, run
//! headless and driven over the DevTools Protocol, its frames drawn in
//! Orbit's window.
//!
//! * [`process`] starts one browser per Orbit and ties it to Orbit's life;
//!   [`cdp`] speaks the protocol over its pipe; [`discover`] finds it.
//! * Each [`Engine`] is a page target ([`target`]) whose screencast frames
//!   are decoded off the UI thread ([`frames`]) and drawn as a GPUI texture
//!   by [`page`], which also turns GPUI's pointer, wheel, keyboard and input
//!   method events into protocol input ([`keys`]).
//! * The page is an image in the window, so GPUI's menus, popovers and
//!   dialogs simply draw over it, on Wayland as on X11.
//! * Because the page is a protocol target, Orbit can pick an element in it
//!   and capture its pixels ([`capture`]).
//!
//! JavaScript dialogs become Orbit dialogs, file inputs open the system's
//! file dialog, downloads go to the Downloads folder under a name no file
//! there has ([`downloads`]) with a notice naming it, and `window.open`, `target="_blank"` and middle-click
//! links are reported like the other engines' new-window requests (the
//! window Chrome made for them is closed). Each page renders at its
//! window's device scale, following it when it changes. Developer tools are not offered: Chrome's
//! inspector can only attach to a headless browser over a debugging port,
//! which any local process could then use.

pub(crate) mod capture;
pub(crate) mod cookies;
pub(crate) mod passkeys;
pub(crate) use orbit_cdp::{cdp, discover};
mod downloads;
mod frames;
use crate::keys;
mod page;
pub(crate) mod process;
pub(crate) mod target;

#[cfg(test)]
mod live_tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{ParentElement as _, Styled as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncWindowContext, Bounds, CursorStyle, Entity, FocusHandle, PathPromptOptions,
    Pixels, SharedString, Task, Window,
};
use serde_json::{Value, json};
use url::Url;

use self::cdp::{BrowserSubscription, Event};
use self::process::LaunchConfig;
use self::target::Target;
use super::{EngineEvent, EngineEvents, NavigationError, report};
use crate::CaptureMode;

/// The Chrome page of one [`BrowserView`](crate::BrowserView).
pub(crate) struct Engine {
    shared: Rc<Shared>,
    _run: Task<()>,
}

/// What the engine, its page element and its event loop share (UI thread only).
pub(crate) struct Shared {
    /// Itself, for tasks that must not keep it alive.
    this: std::rc::Weak<Shared>,
    events: EngineEvents,
    target: RefCell<Option<Target>>,
    /// Browser-level events (titles, popups, downloads) for this page.
    browser_events: RefCell<Option<BrowserSubscription>>,
    /// What to load once the page exists.
    pending_url: RefCell<Option<String>>,
    /// The element's bounds in window pixels, as last laid out.
    bounds: Cell<Bounds<Pixels>>,
    /// The CSS size, device scale and mobile layout Chrome was last told to
    /// lay out at.
    metrics: Cell<((u32, u32), f32, bool)>,
    /// When Chrome was last told new metrics: frames a moment after can
    /// still be of the old ones.
    metrics_changed: Cell<Instant>,
    /// Frames shown so far.
    shown: Cell<u64>,
    /// A fresh frame is due to be asked for if none is shown
    /// ([`Self::refresh_frame_unless_shown`]): one request for a run of
    /// skipped frames, not one each.
    refresh_due: Cell<bool>,
    /// The window's device scale, as last painted.
    window_scale: Cell<f32>,
    visible: Cell<bool>,
    screencasting: Cell<bool>,
    pub(crate) texture: RefCell<page::Texture>,
    /// The cursor the page asked for.
    cursor: Cell<CursorStyle>,
    focus: FocusHandle,
    /// Whether Chrome was last told the page has focus.
    page_focused: Cell<bool>,
    mode: Cell<CaptureMode>,
    /// IME text being composed.
    composing: RefCell<Option<String>>,
    /// Where the pointer last pressed, for the input method's candidate window.
    last_press: Cell<gpui_kit::Point<Pixels>>,
    /// Downloads on their way: guid → file name.
    downloads: RefCell<HashMap<String, String>>,
    stats: RefCell<page::FrameStats>,
    /// The platform text input's view of the page.
    input: RefCell<Option<Entity<page::PageInput>>>,
    /// The mouse buttons the page was told are down (DevTools bits).
    pressed: Cell<u8>,
    /// Keys the page got a press of, to give it their release (also when
    /// it loses the keyboard while they are down).
    keys_down: RefCell<HashMap<String, gpui_kit::Keystroke>>,
    /// The region being dragged out for a capture, in window pixels.
    region: Cell<Option<(gpui_kit::Point<Pixels>, gpui_kit::Point<Pixels>)>>,
    /// The page's zoom (1 is 100%).
    zoom: Cell<f32>,
    /// The screen the page is laid out for.
    viewport: Cell<crate::Viewport>,
    /// The colour scheme the page is told the system uses.
    appearance: Cell<crate::Appearance>,
    /// A screen recording being made.
    recorder: RefCell<Option<crate::recording::Recorder>>,
    /// Where the pointer is over the page (CSS pixels), while it is.
    pointer: Cell<Option<(f32, f32)>>,
    /// Frame pixels per CSS pixel, as of the last frame shown.
    frame_scale: Cell<f32>,
}

impl Engine {
    /// Starts the page: the shared browser (launched if needed), a target in
    /// it, then [`EngineEvent::Ready`] or [`EngineEvent::Unavailable`].
    pub(crate) fn new(
        initial: Option<&Url>,
        attach: Option<String>,
        events: EngineEvents,
        config: LaunchConfig,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let scale = window.scale_factor();
        let shared = Rc::new_cyclic(|this| Shared {
            this: this.clone(),
            events,
            target: RefCell::default(),
            browser_events: RefCell::default(),
            pending_url: RefCell::new(initial.map(Url::to_string)),
            bounds: Cell::new(Bounds::default()),
            metrics: Cell::new(((0, 0), scale, false)),
            metrics_changed: Cell::new(Instant::now()),
            shown: Cell::new(0),
            refresh_due: Cell::new(false),
            window_scale: Cell::new(scale),
            visible: Cell::new(true),
            screencasting: Cell::new(true),
            texture: RefCell::default(),
            cursor: Cell::new(CursorStyle::Arrow),
            focus: cx.focus_handle(),
            page_focused: Cell::new(false),
            mode: Cell::new(CaptureMode::None),
            composing: RefCell::default(),
            last_press: Cell::new(gpui_kit::Point::default()),
            downloads: RefCell::default(),
            stats: RefCell::default(),
            input: RefCell::default(),
            pressed: Cell::new(0),
            keys_down: RefCell::default(),
            region: Cell::new(None),
            zoom: Cell::new(1.),
            viewport: Cell::new(crate::Viewport::Fill),
            appearance: Cell::new(crate::Appearance::System),
            recorder: RefCell::default(),
            pointer: Cell::new(None),
            frame_scale: Cell::new(scale),
        });
        let input = cx.new(|_| page::PageInput::new(Rc::downgrade(&shared)));
        *shared.input.borrow_mut() = Some(input);
        let weak = Rc::downgrade(&shared);
        let run = window.spawn(cx, async move |cx| {
            if let Err(err) = run(weak.clone(), config, attach, cx).await
                && let Some(shared) = weak.upgrade()
            {
                report(&shared.events, EngineEvent::Unavailable(format!("{err:#}")));
            }
        });
        Self { shared, _run: run }
    }

    pub(crate) fn navigate(&self, url: &Url, cx: &mut App) {
        self.shared.navigate(url.to_string(), cx);
    }

    pub(crate) fn back(&self, cx: &mut App) {
        self.shared.go(-1, cx);
    }

    pub(crate) fn forward(&self, cx: &mut App) {
        self.shared.go(1, cx);
    }

    pub(crate) fn reload(&self, _: &mut App) {
        self.shared.send("Page.reload", json!({}));
    }

    pub(crate) fn stop(&self, _: &mut App) {
        self.shared.send("Page.stopLoading", json!({}));
    }

    /// Asks Chrome for the page's developer tools, which open as a page of
    /// their own: [`EngineEvent::DevToolsOpened`] names it, for the owner
    /// to show beside this one. Whether they are open is the owner's to know.
    pub(crate) fn toggle_devtools(&self, cx: &mut App) -> Option<bool> {
        self.shared.open_devtools(cx);
        None
    }

    /// Starts recording what the page shows, with the pointer, or stops and
    /// encodes the recording off the UI thread.
    pub(crate) fn set_recording(&self, recording: bool, cx: &mut App) {
        if recording {
            if self.shared.recorder.borrow().is_none() {
                *self.shared.recorder.borrow_mut() = Some(crate::recording::Recorder::new(Instant::now()));
                report(&self.shared.events, EngineEvent::RecordingChanged(true));
                // The page as it is now is the first frame.
                self.shared.send("Page.stopScreencast", json!({}));
                self.shared.send("Page.startScreencast", screencast_params());
            }
        } else {
            self.shared.stop_recording(cx);
        }
    }

    /// A handle that sends DevTools Protocol commands to the page from any task.
    pub(crate) fn session(&self) -> Option<target::Handle> {
        self.shared.session_handle()
    }

    /// Mutes or unmutes the page's sound (its media elements and Web Audio).
    pub(crate) fn set_muted(&self, muted: bool, _: &mut App) {
        self.shared.send("Runtime.evaluate", json!({ "expression": super::mute_script(muted) }));
    }

    /// Reloads the page, fetching everything again instead of from the cache.
    pub(crate) fn hard_reload(&self, _: &mut App) {
        self.shared.send("Page.reload", json!({ "ignoreCache": true }));
    }

    /// Clears the preview profile's cache or cookies: every page's, as a
    /// browser does.
    pub(crate) fn clear_data(&self, what: crate::ClearData, _: &mut App) {
        let method = match what {
            crate::ClearData::Cache => "Network.clearBrowserCache",
            crate::ClearData::Cookies => "Network.clearBrowserCookies",
        };
        self.shared.send(method, json!({}));
    }

    pub(crate) fn tracks_history(&self) -> bool {
        true
    }

    /// A hidden page stops sending frames; it keeps running.
    pub(crate) fn set_visible(&self, visible: bool, _: &mut App) {
        self.shared.visible.set(visible);
        self.shared.sync_screencast();
        if !visible {
            self.shared.set_mode(CaptureMode::None);
            // A hidden page isn't painted, so paint can't take the keyboard
            // from it: keys held as it went get their release now.
            self.shared.sync_focus(false);
        }
    }

    pub(crate) fn focus_parent(&self) {}

    pub(crate) fn page(&self) -> AnyElement {
        page::render(self.shared.clone())
    }

    pub(crate) fn release(self, _: &mut App) {
        // Dropping the target closes it; dropping the last page stops Chrome.
    }

    /// Starts picking an element, or selecting a region to capture.
    pub(crate) fn set_capture_mode(&self, mode: CaptureMode, window: &mut Window, cx: &mut App) {
        self.shared.set_mode(mode);
        if mode != CaptureMode::None {
            self.shared.focus.focus(window, cx);
        }
    }

    /// Captures what the page shows now and reports it.
    pub(crate) fn capture_view(&self, cx: &mut App) {
        self.shared.capture_region(None, cx);
    }

    pub(crate) fn set_zoom(&self, zoom: f32, _: &mut App) {
        self.shared.set_zoom(zoom);
    }

    pub(crate) fn zooms(&self) -> bool {
        true
    }

    pub(crate) fn set_viewport(&self, viewport: crate::Viewport) {
        self.shared.set_viewport(viewport);
    }

    pub(crate) fn set_appearance(&self, appearance: crate::Appearance) {
        self.shared.set_appearance(appearance);
    }

    pub(crate) fn find(&self, query: &str, forward: bool, cx: &mut App) {
        self.shared.find(query, forward, cx);
    }

    pub(crate) fn finds(&self) -> bool {
        true
    }

    pub(crate) fn stop_finding(&self, _: &mut App) {
        self.shared.stop_finding();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shared.texture.borrow_mut().release();
        self.shared.browser_events.borrow_mut().take();
        self.shared.target.borrow_mut().take();
    }
}

/// Launches or reuses the browser, opens the page and runs its event loop.
async fn run(
    weak: std::rc::Weak<Shared>,
    config: LaunchConfig,
    attach: Option<String>,
    cx: &mut AsyncWindowContext,
) -> anyhow::Result<()> {
    let browser = process::shared(&config)?;
    let (events_tx, mut events) = mpsc::unbounded::<Event>();
    let (wake_tx, mut wake) = mpsc::unbounded::<()>();
    let (css_size, scale) = weak.upgrade().map(|s| (s.layout().css, s.render_scale())).unwrap_or(((800, 600), 1.));
    let target = match attach {
        Some(id) => Target::attach(browser.clone(), id, css_size, scale, events_tx.clone(), wake_tx).await,
        None => Target::open(browser.clone(), css_size, scale, events_tx.clone(), wake_tx).await,
    };
    let target = target.map_err(|err| {
        anyhow::anyhow!("{} didn’t start: {err:#}", discover::display_name(&config.program))
    })?;
    // Titles, popups and downloads arrive as browser-level events.
    let browser_events = browser.connection().subscribe_browser({
        let events = events_tx.clone();
        move |event| {
            let _ = events.unbounded_send(event);
        }
    });
    browser.connection().send(None, "Target.setDiscoverTargets", json!({ "discover": true }));
    // Saved under their ids while they run, then moved to Downloads under a
    // free name: Chrome itself would write over a file of the same name.
    browser.connection().send(
        None,
        "Browser.setDownloadBehavior",
        match dirs::download_dir() {
            Some(_) => json!({ "behavior": "allowAndName", "downloadPath": browser.staging_dir(), "eventsEnabled": true }),
            None => json!({ "behavior": "deny" }),
        },
    );
    target.send("Inspector.enable", json!({}));

    let Some(shared) = weak.upgrade() else { return Ok(()) };
    *shared.browser_events.borrow_mut() = Some(browser_events);
    *shared.target.borrow_mut() = Some(target);
    shared.metrics.set((css_size, scale, false));
    shared.metrics_changed.set(Instant::now());
    shared.sync_emulation();
    // The element may have been laid out, or moved to another screen, meanwhile.
    shared.sync_metrics();
    shared.sync_screencast();
    log::debug!("preview: page ready at {css_size:?} CSS pixels, scale {scale}");
    report(&shared.events, EngineEvent::Ready);
    if let Some(url) = shared.pending_url.borrow_mut().take() {
        cx.update(|_, cx| shared.navigate(url, cx))?;
    }
    drop(shared);

    loop {
        futures::select_biased! {
            woken = wake.next() => {
                if woken.is_none() {
                    break;
                }
                let Some(shared) = weak.upgrade() else { break };
                cx.update(|window, cx| shared.show_frame(window, cx))?;
            }
            event = events.next() => {
                let Some(event) = event else { break };
                let Some(shared) = weak.upgrade() else { break };
                let closed = event.is_closed();
                cx.update(|window, cx| shared.handle(event, window, cx))?;
                if closed {
                    break;
                }
            }
        }
    }
    Ok(())
}

impl Shared {
    fn send(&self, method: &str, params: Value) {
        if let Some(target) = self.target.borrow().as_ref() {
            target.send(method, params);
        }
    }

    fn notify(&self, method: &str, params: Value) {
        if let Some(target) = self.target.borrow().as_ref() {
            target.notify(method, params);
        }
    }

    /// A command's reply, or an error when there is no page.
    fn call(&self, method: &str, params: Value) -> impl Future<Output = anyhow::Result<Value>> + 'static + use<> {
        let call = {
            let target = self.target.borrow();
            target.as_ref().map(|target| target.call(method, params))
        };
        async move {
            match call {
                Some(call) => call.await,
                None => Err(anyhow::anyhow!("the page has closed")),
            }
        }
    }

    fn target_id(&self) -> Option<String> {
        self.target.borrow().as_ref().map(|t| t.id().to_owned())
    }

    /// Where the page goes in its element, and its CSS size, for the
    /// element's bounds, the zoom and the viewport.
    pub(crate) fn layout(&self) -> crate::PageLayout {
        let size = self.bounds.get().size;
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        let panel = if width < 1. || height < 1. { (800., 600.) } else { (width, height) };
        crate::PageLayout::new(panel, self.viewport.get(), self.zoom.get())
    }

    /// Device pixels per CSS pixel the page renders at: the window's
    /// scale times how much bigger a CSS pixel is drawn, so frames stay sharp.
    fn render_scale(&self) -> f32 {
        self.window_scale.get() * self.layout().factor
    }

    /// The page's area in window pixels.
    pub(crate) fn page_bounds(&self) -> Bounds<Pixels> {
        let layout = self.layout();
        let origin = self.bounds.get().origin;
        Bounds {
            origin: gpui_kit::point(origin.x + gpui_kit::px(layout.offset.0), origin.y + gpui_kit::px(layout.offset.1)),
            size: gpui_kit::size(gpui_kit::px(layout.drawn.0), gpui_kit::px(layout.drawn.1)),
        }
    }

    /// Lays the page out at the element's size (or the emulated device's,
    /// over the zoom) and renders it at the window's scale, once any of
    /// that changed (a resize; a move to a monitor with another scale; a
    /// zoom). Nothing is sent before the page exists: it opens at what is
    /// current then.
    pub(crate) fn sync_metrics(&self) {
        let target = self.target.borrow();
        let Some(target) = target.as_ref() else { return };
        let mobile = self.viewport.get().device().is_some_and(|d| d.mobile);
        let wanted = (self.layout().css, self.render_scale(), mobile);
        let before = self.metrics.replace(wanted);
        if before != wanted {
            if before.1 != wanted.1 {
                log::debug!("preview: rendering at {} for scale {}", target.browser().screen_for(wanted.1).scale, wanted.1);
            }
            target.set_metrics(wanted.0, wanted.1, wanted.2);
            self.metrics_changed.set(Instant::now());
        }
    }

    /// Tells the page the colour scheme and whether it is on a touch screen.
    fn sync_emulation(&self) {
        let scheme = self.appearance.get().media().unwrap_or("");
        self.send("Emulation.setEmulatedMedia", json!({ "features": [{ "name": "prefers-color-scheme", "value": scheme }] }));
        let touch = self.viewport.get().device().is_some_and(|d| d.mobile);
        self.send("Emulation.setTouchEmulationEnabled", json!({ "enabled": touch, "maxTouchPoints": 5 }));
        self.send("Emulation.setEmitTouchEventsForMouse", json!({ "enabled": touch, "configuration": "mobile" }));
    }

    pub(crate) fn set_zoom(&self, zoom: f32) {
        self.zoom.set(zoom);
        self.sync_metrics();
    }

    pub(crate) fn set_viewport(&self, viewport: crate::Viewport) {
        let touch = |v: crate::Viewport| v.device().is_some_and(|d| d.mobile);
        let before = self.viewport.replace(viewport);
        if touch(before) != touch(viewport) {
            self.sync_emulation();
        }
        self.sync_metrics();
    }

    pub(crate) fn set_appearance(&self, appearance: crate::Appearance) {
        if self.appearance.replace(appearance) != appearance {
            self.sync_emulation();
        }
    }

    /// Finds `query` in the page, the next match (or the previous one),
    /// and reports how many there are.
    pub(crate) fn find(&self, query: &str, forward: bool, cx: &mut App) {
        let call = self.call(
            "Runtime.evaluate",
            json!({ "expression": super::find_script(query, forward), "returnByValue": true }),
        );
        let events = self.events.clone();
        cx.spawn(async move |_| {
            if let Ok(reply) = call.await {
                report(&events, super::find_result(&reply["result"]["value"]));
            }
        })
        .detach();
    }

    pub(crate) fn stop_finding(&self) {
        self.send("Runtime.evaluate", json!({ "expression": super::STOP_FIND_SCRIPT }));
    }

    /// Screencasts while the page is shown, and not while it is hidden.
    fn sync_screencast(&self) {
        let want = self.visible.get();
        if self.screencasting.replace(want) == want && want {
            // Started with the target; nothing to do.
            return;
        }
        if want {
            self.send("Page.startScreencast", screencast_params());
        } else {
            self.send("Page.stopScreencast", json!({}));
        }
    }

    /// After a load or a resize the page must show: Chrome sometimes sends
    /// no screencast frame for a page that changed while its renderer was
    /// being swapped (a cross-site navigation, a resize at the same time),
    /// and a page that doesn't change sends none after. If none arrived a
    /// moment later, the screencast is restarted, which sends the current one.
    fn ensure_frame(&self, cx: &mut App) {
        let Some(before) = self.target.borrow().as_ref().map(|t| t.frames().received()) else { return };
        let this = self.this.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            let Some(shared) = this.upgrade() else { return };
            let came = shared.target.borrow().as_ref().is_none_or(|t| t.frames().received() != before);
            // A hidden page has no screencast to restart.
            if came || !shared.screencasting.get() {
                return;
            }
            shared.send("Page.stopScreencast", json!({}));
            shared.send("Page.startScreencast", screencast_params());
        })
        .detach();
    }

    /// Restarts the screencast (which sends the current frame) if no frame
    /// is shown in a moment.
    fn refresh_frame_unless_shown(&self, cx: &mut App) {
        if self.refresh_due.replace(true) {
            return;
        }
        let (before, this) = (self.shown.get(), self.this.clone());
        cx.spawn(async move |cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            let Some(shared) = this.upgrade() else { return };
            shared.refresh_due.set(false);
            if shared.shown.get() == before && shared.screencasting.get() {
                shared.send("Page.stopScreencast", json!({}));
                shared.send("Page.startScreencast", screencast_params());
            }
        })
        .detach();
    }

    /// Tells Chrome whether the page has the keyboard (focused, in the
    /// active window), so it shows its caret and focus rings only then. A
    /// page that loses it gets the release of every key still down, or it
    /// would see them held forever.
    pub(crate) fn sync_focus(&self, focused: bool) {
        if self.page_focused.replace(focused) != focused {
            self.send("Emulation.setFocusEmulationEnabled", json!({ "enabled": focused }));
            if !focused {
                self.release_keys();
            }
        }
    }

    fn release_keys(&self) {
        let held: Vec<gpui_kit::Keystroke> = self.keys_down.borrow_mut().drain().map(|(_, k)| k).collect();
        for keystroke in held {
            if let Some(params) = keys::key_up(&keystroke) {
                self.notify("Input.dispatchKeyEvent", params);
            }
        }
    }

    fn navigate(&self, url: String, cx: &mut App) {
        let Some(target) = self.target.borrow().as_ref().map(|t| t.call("Page.navigate", json!({ "url": url }))) else {
            *self.pending_url.borrow_mut() = Some(url);
            return;
        };
        let events = self.events.clone();
        cx.spawn(async move |_| match target.await {
            Ok(reply) => {
                if let Some(error) = reply.get("errorText").and_then(Value::as_str).filter(|e| !e.is_empty()) {
                    report(&events, EngineEvent::NavigationFinished(navigation_error(error)));
                }
            }
            Err(err) => log::warn!("navigating the preview: {err:#}"),
        })
        .detach();
    }

    /// Moves `delta` entries through the page's history.
    fn go(&self, delta: i64, cx: &mut App) {
        let Some(session) = self.session_handle() else { return };
        cx.spawn(async move |_| {
            let Ok(history) = session.call("Page.getNavigationHistory", json!({})).await else { return };
            let index = history["currentIndex"].as_i64().unwrap_or_default() + delta;
            let Some(entry) = usize::try_from(index).ok().and_then(|ix| history["entries"].get(ix)) else { return };
            // The blank page every target starts on is not a place to go back to.
            if entry["url"] == "about:blank" {
                return;
            }
            session.send("Page.navigateToHistoryEntry", json!({ "entryId": entry["id"] }));
        })
        .detach();
    }

    /// The pointer moved over the page or pressed, in CSS pixels: a
    /// recording draws it. (One that reached its length stops with the
    /// next frame.)
    pub(crate) fn note_pointer(&self, position: Option<(f32, f32)>, pressed: bool) {
        self.pointer.set(position);
        let scale = self.frame_scale.get();
        if let Some(recorder) = self.recorder.borrow_mut().as_mut() {
            let pointer = position.map(|(x, y)| crate::recording::Pointer { x: x * scale, y: y * scale, pressed });
            recorder.set_pointer(pointer, Instant::now());
        }
    }

    /// Ends the recording, if one is being made, and reports it once encoded.
    fn stop_recording(&self, cx: &mut App) {
        let Some(recorder) = self.recorder.borrow_mut().take() else { return };
        report(&self.events, EngineEvent::RecordingChanged(false));
        let events = self.events.clone();
        let stopped = Instant::now();
        let encoding = cx.background_spawn(async move { recorder.finish(stopped) });
        cx.spawn(async move |_| {
            if let Some(recording) = encoding.await {
                report(&events, EngineEvent::Captured(crate::Capture::Recording(recording)));
            }
        })
        .detach();
    }

    /// Opens Chrome's developer tools for this page, as a page of their own
    /// that this browser owns, and reports it.
    fn open_devtools(&self, cx: &mut App) {
        let Some((browser, id)) = self.target.borrow().as_ref().map(|t| (t.browser().clone(), t.id().to_owned())) else {
            return;
        };
        let events = self.events.clone();
        browser.creating();
        cx.spawn(async move |_| {
            match browser.connection().call(None, "Target.openDevTools", json!({ "targetId": id })).await {
                Ok(reply) if reply["targetId"].is_string() => {
                    let devtools = reply["targetId"].as_str().unwrap_or_default().to_owned();
                    browser.adopt(&devtools);
                    report(&events, EngineEvent::DevToolsOpened(devtools));
                }
                other => {
                    browser.creation_failed();
                    log::warn!("opening the preview's developer tools: {other:?}");
                }
            }
        })
        .detach();
    }

    /// A handle that talks to this page from a task.
    fn session_handle(&self) -> Option<target::Handle> {
        self.target.borrow().as_ref().map(Target::handle)
    }

    /// Reads the page's history and reports where it can go.
    fn refresh_history(&self, cx: &mut App) {
        let history = self.call("Page.getNavigationHistory", json!({}));
        let events = self.events.clone();
        cx.spawn(async move |_| {
            let Ok(history) = history.await else { return };
            let (can_go_back, can_go_forward) = history_moves(&history);
            report(&events, EngineEvent::HistoryChanged { can_go_back, can_go_forward });
        })
        .detach();
    }

    /// Shows the newest decoded frame.
    fn show_frame(&self, window: &mut Window, cx: &mut App) {
        let Some(frame) = self.target.borrow().as_ref().and_then(|t| t.frames().take()) else { return };
        // While the page's window moves to a screen of another scale, a
        // frame or two come distorted: skipped, and the screencast asked
        // for a fresh one if none follows (a still page sends no more).
        if !frame.metadata.fits(frame.width, frame.height) && self.metrics_changed.get().elapsed() < METRICS_SETTLE {
            log::trace!("preview: skipped a {}×{} frame caught between two scales", frame.width, frame.height);
            self.refresh_frame_unless_shown(cx);
            return;
        }
        self.shown.set(self.shown.get() + 1);
        let shown = Instant::now();
        if frame.metadata.css_width > 0. {
            self.frame_scale.set(frame.width as f32 / frame.metadata.css_width);
        }
        let full = match self.recorder.borrow_mut().as_mut() {
            Some(recorder) => {
                recorder.push_frame(&frame.bgra, frame.width, frame.height, shown);
                recorder.is_full(shown)
            }
            None => false,
        };
        if full {
            self.stop_recording(cx);
        }
        self.stats.borrow_mut().record(&frame, shown);
        self.texture.borrow_mut().upload(frame, window);
    }

    fn handle(&self, event: Event, window: &mut Window, cx: &mut App) {
        let own = self.target_id();
        let is_main_frame = |frame: &str| own.as_deref() == Some(frame);
        match event.method.as_str() {
            cdp::CLOSED => {
                self.texture.borrow_mut().release();
                report(&self.events, EngineEvent::Crashed);
            }
            "Inspector.targetCrashed" => report(&self.events, EngineEvent::Crashed),
            "Page.frameStartedLoading" if is_main_frame(event.str("frameId")) => {
                report(&self.events, EngineEvent::NavigationStarted)
            }
            "Page.frameStoppedLoading" if is_main_frame(event.str("frameId")) => {
                report(&self.events, EngineEvent::NavigationFinished(None));
                self.refresh_history(cx);
                self.ensure_frame(cx);
            }
            "Page.frameResized" => self.ensure_frame(cx),
            "Page.screencastVisibilityChanged" if event.params["visible"] == true => self.ensure_frame(cx),
            "Page.frameNavigated" => {
                let frame = &event.params["frame"];
                if frame.get("parentId").is_none() {
                    let url = frame["unreachableUrl"].as_str().filter(|u| !u.is_empty()).or(frame["url"].as_str());
                    if let Some(url) = url {
                        report(&self.events, EngineEvent::UrlChanged(url.to_owned()));
                    }
                    self.refresh_history(cx);
                }
            }
            "Page.navigatedWithinDocument" if is_main_frame(event.str("frameId")) => {
                report(&self.events, EngineEvent::UrlChanged(event.str("url").to_owned()));
                self.refresh_history(cx);
            }
            "Target.targetInfoChanged" | "Target.targetCreated" => {
                let info = &event.params["targetInfo"];
                let id = info["targetId"].as_str().unwrap_or_default();
                if own.as_deref() == Some(id) {
                    let title = info["title"].as_str().unwrap_or_default();
                    let url = info["url"].as_str().unwrap_or_default();
                    // Chrome shows the address as the title of a page without one.
                    let title = if title == url || url.ends_with(title) { "" } else { title };
                    report(&self.events, EngineEvent::TitleChanged(title.to_owned()));
                } else if event.method == "Target.targetCreated" && info["type"] == "page" && own.is_some() {
                    self.new_page(id, info["openerId"].as_str(), cx);
                }
            }
            "Page.windowOpen" => {
                let url = event.str("url").to_owned();
                if let Some(target) = self.target.borrow().as_ref() {
                    target.browser().note_window_open(&url);
                }
                report(&self.events, EngineEvent::NewWindowRequested(url));
            }
            "Runtime.bindingCalled" if event.str("name") == target::CURSOR_BINDING => {
                let cursor = css_cursor(event.str("payload"));
                if self.cursor.replace(cursor) != cursor {
                    report(&self.events, EngineEvent::CursorChanged(Some(cursor)));
                }
            }
            "Runtime.bindingCalled" if event.str("name") == super::PAGE_BINDING => {
                if let Some(event) = super::page_message(event.str("payload")) {
                    report(&self.events, event);
                }
            }
            "Page.javascriptDialogOpening" => self.open_dialog(&event.params, window, cx),
            "Page.fileChooserOpened" => self.choose_files(&event.params, cx),
            "Browser.downloadWillBegin" if is_main_frame(event.str("frameId")) => {
                self.downloads.borrow_mut().insert(event.str("guid").to_owned(), event.str("suggestedFilename").to_owned());
            }
            "Browser.downloadProgress" => self.download_progress(&event.params, window, cx),
            "Overlay.inspectNodeRequested" => {
                let node = event.params["backendNodeId"].clone();
                self.set_mode(CaptureMode::None);
                self.capture_element(node, cx);
            }
            _ => {}
        }
    }

    /// A page this preview didn't make appeared in the browser. Chrome makes
    /// one for `window.open` and `target="_blank"` (reported by
    /// `Page.windowOpen`), and also for a middle-click or a link without an
    /// opener, which nothing reports. None of them is shown, so each is
    /// closed here, once its address is known routed as a new window unless
    /// that was reported already. Other previews' pages, and popups of
    /// theirs, are theirs.
    fn new_page(&self, id: &str, opener: Option<&str>, cx: &mut App) {
        let Some((browser, own)) = self.target.borrow().as_ref().map(|t| (t.browser().clone(), t.id().to_owned())) else { return };
        if id == own {
            return;
        }
        match opener {
            Some(opener) if opener == own => {
                // A popup this page opened: `Page.windowOpen` reported where to.
                browser.take_window_open(None);
                browser.connection().send(None, "Target.closeTarget", json!({ "targetId": id }));
                return;
            }
            Some(opener) if browser.is_own(opener) => return,
            _ => {}
        }
        // Possibly a preview's page whose creation hasn't answered yet:
        // decided once its address is known, or after a while.
        if browser.is_own(id) || !browser.claim_stray(id, &own) {
            return;
        }
        let (id, events) = (id.to_owned(), self.events.clone());
        cx.spawn(async move |cx| {
            let deadline = Instant::now() + std::time::Duration::from_secs(3);
            let url = loop {
                if browser.is_own(&id) {
                    browser.release_stray(&id);
                    return;
                }
                let Ok(info) = browser.connection().call(None, "Target.getTargetInfo", json!({ "targetId": id })).await else {
                    // Gone already.
                    browser.release_stray(&id);
                    return;
                };
                let url = info["targetInfo"]["url"].as_str().unwrap_or_default();
                // Developer tools a preview opened: that preview shows them.
                if url.starts_with("devtools://") {
                    browser.release_stray(&id);
                    return;
                }
                if !url.is_empty() && url != "about:blank" {
                    break Some(url.to_owned());
                }
                if Instant::now() >= deadline {
                    break None;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
            };
            if browser.is_own(&id) || (url.is_none() && browser.is_creating()) {
                browser.release_stray(&id);
                return;
            }
            if let Some(url) = url
                && !browser.take_window_open(Some(&url))
            {
                report(&events, EngineEvent::NewWindowRequested(url));
            }
            browser.connection().send(None, "Target.closeTarget", json!({ "targetId": id }));
            browser.release_stray(&id);
        })
        .detach();
    }

    /// JavaScript's `alert`, `confirm` and `prompt` as Orbit dialogs.
    fn open_dialog(&self, params: &Value, window: &mut Window, cx: &mut App) {
        let kind = params["type"].as_str().unwrap_or("alert").to_owned();
        let Some(session) = self.session_handle() else { return };
        if kind == "beforeunload" {
            // Leaving is what the user asked for.
            session.send("Page.handleJavaScriptDialog", json!({ "accept": true }));
            return;
        }
        let message: SharedString = params["message"].as_str().unwrap_or_default().to_owned().into();
        let origin: SharedString = params["url"]
            .as_str()
            .and_then(|u| Url::parse(u).ok())
            .map(|u| crate::host_label(&u))
            .unwrap_or_else(|| "The page".into())
            .into();
        let prompt = (kind == "prompt").then(|| {
            let default = params["defaultPrompt"].as_str().unwrap_or_default().to_owned();
            cx.new(|cx| InputState::new(window, cx).default_value(default))
        });
        let answered = Rc::new(Cell::new(false));
        let answer = {
            let answered = answered.clone();
            let session = session.clone();
            let prompt = prompt.clone();
            move |accept: bool, cx: &App| {
                if answered.replace(true) {
                    return;
                }
                let mut reply = json!({ "accept": accept });
                if let Some(prompt) = &prompt {
                    reply["promptText"] = Value::String(prompt.read(cx).value().to_string());
                }
                session.send("Page.handleJavaScriptDialog", reply);
            }
        };
        let answer = Rc::new(answer);
        let confirm = kind != "alert";
        let title = format!("{origin} says");
        if let Some(prompt) = prompt {
            // A prompt needs a field: a plain dialog with its own buttons.
            let focus = prompt.clone();
            window.open_dialog(cx, move |dialog, _, cx| {
                let theme = gpui_kit::component::ActiveTheme::theme(cx);
                let ok = answer.clone();
                let cancel = answer.clone();
                let close = answer.clone();
                let ok_button = answer.clone();
                let cancel_button = answer.clone();
                dialog
                    .title(title.clone())
                    .w(gpui_kit::px(420.))
                    .button_props(
                        DialogButtonProps::default()
                            .on_ok(move |_, _, cx| {
                                ok(true, cx);
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                cancel(false, cx);
                                true
                            }),
                    )
                    .on_close(move |_, _, cx| close(false, cx))
                    .child(
                        v_flex()
                            .gap_3()
                            .when(!message.is_empty(), |body| {
                                body.child(
                                    gpui_kit::div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(message.clone()),
                                )
                            })
                            .child(Input::new(&prompt).small()),
                    )
                    .footer(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap_2()
                            .child(Button::new("page-prompt-cancel").small().outline().label("Cancel").on_click(
                                move |_, window, cx| {
                                    cancel_button(false, cx);
                                    window.close_dialog(cx);
                                },
                            ))
                            .child(Button::new("page-prompt-ok").small().primary().label("OK").on_click(
                                move |_, window, cx| {
                                    ok_button(true, cx);
                                    window.close_dialog(cx);
                                },
                            )),
                    )
            });
            focus.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let ok = answer.clone();
            let cancel = answer.clone();
            let close = answer.clone();
            let mut dialog = dialog
                .title(title.clone())
                .description(message.clone())
                .on_ok(move |_, _, cx| {
                    ok(true, cx);
                    true
                })
                .on_cancel(move |_, _, cx| {
                    cancel(false, cx);
                    true
                })
                .on_close(move |_, _, cx| close(false, cx));
            if confirm {
                dialog = dialog.confirm();
            }
            dialog
        });
    }

    /// A file input was clicked: the system's file dialog picks the files.
    fn choose_files(&self, params: &Value, cx: &mut App) {
        let Some(session) = self.session_handle() else { return };
        let node = params["backendNodeId"].clone();
        let multiple = params["mode"] == "selectMultiple";
        let picked =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple, prompt: None });
        cx.spawn(async move |_| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let files: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            session.send("DOM.setFileInputFiles", json!({ "files": files, "backendNodeId": node }));
        })
        .detach();
    }

    fn download_progress(&self, params: &Value, window: &mut Window, cx: &mut App) {
        let guid = params["guid"].as_str().unwrap_or_default();
        match params["state"].as_str() {
            Some("completed") => {
                let Some(suggested) = self.downloads.borrow_mut().remove(guid) else { return };
                let (Some(dir), Some(staging)) = (dirs::download_dir(), self.staging_dir()) else { return };
                let staged = staging.join(guid);
                let handle = window.window_handle();
                cx.spawn(async move |cx| {
                    let to = dir.clone();
                    let name = suggested.clone();
                    let delivered = cx.background_spawn(async move { downloads::deliver(&staged, &to, &name) }).await;
                    let _ = handle.update(cx, |_, window, cx| match delivered {
                        Ok(path) => {
                            let note = Notification::info(downloads::notice(&path, &dir, &suggested))
                                .title("Downloaded from the preview")
                                .action(move |_, _, _| {
                                    let path = path.clone();
                                    Button::new("preview-download-show")
                                        .small()
                                        .label("Show in folder")
                                        .on_click(move |_, _, cx| cx.reveal_path(&path))
                                });
                            window.push_notification(note, cx);
                        }
                        Err(err) => window.push_notification(
                            Notification::error(format!("Couldn’t save “{suggested}” to your Downloads folder: {err}."))
                                .title("Download failed"),
                            cx,
                        ),
                    });
                })
                .detach();
            }
            Some("canceled") => {
                self.downloads.borrow_mut().remove(guid);
                if let Some(staging) = self.staging_dir() {
                    let _ = std::fs::remove_file(staging.join(guid));
                }
            }
            _ => {}
        }
    }

    fn staging_dir(&self) -> Option<PathBuf> {
        self.target.borrow().as_ref().map(|t| t.browser().staging_dir().to_owned())
    }

    fn set_mode(&self, mode: CaptureMode) {
        let before = self.mode.replace(mode);
        if before == mode {
            return;
        }
        if before == CaptureMode::Element {
            self.send("Overlay.setInspectMode", json!({ "mode": "none", "highlightConfig": {} }));
            self.send("Overlay.hideHighlight", json!({}));
        }
        if mode == CaptureMode::Element {
            self.send("DOM.enable", json!({}));
            self.send("Overlay.enable", json!({}));
            self.send(
                "Overlay.setInspectMode",
                json!({ "mode": "searchForNode", "highlightConfig": capture::HIGHLIGHT.clone() }),
            );
        }
        report(&self.events, EngineEvent::CaptureModeChanged(mode));
    }

    /// The element the user clicked while picking, with a crop of it.
    fn capture_element(&self, node: Value, cx: &mut App) {
        let Some(session) = self.session_handle() else { return };
        let events = self.events.clone();
        cx.spawn(async move |_| match capture::element(&session, node).await {
            Ok(element) => report(&events, EngineEvent::Captured(crate::Capture::Element(element))),
            Err(err) => log::warn!("picking an element: {err:#}"),
        })
        .detach();
    }

    /// The page, or a region of it in CSS pixels from its top left corner.
    pub(crate) fn capture_region(&self, region: Option<Bounds<f32>>, cx: &mut App) {
        self.set_mode(CaptureMode::None);
        let Some(session) = self.session_handle() else { return };
        let events = self.events.clone();
        cx.spawn(async move |_| match capture::screenshot(&session, region).await {
            Ok(shot) => report(&events, EngineEvent::Captured(crate::Capture::Screenshot(shot))),
            Err(err) => log::warn!("capturing the preview: {err:#}"),
        })
        .detach();
    }
}

/// How long after new metrics a distorted frame is taken for one of the
/// old metrics (and skipped) rather than what the page shows.
const METRICS_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

/// `Page.startScreencast` parameters: JPEG (PNG costs Chrome ~5× the
/// encoding time), every frame.
pub(crate) fn screencast_params() -> Value {
    json!({ "format": "jpeg", "quality": 90, "everyNthFrame": 1 })
}

/// Whether `Page.getNavigationHistory`'s answer has somewhere to go back
/// and forward to. The blank page a target starts on doesn't count.
pub(crate) fn history_moves(history: &Value) -> (bool, bool) {
    let current = history["currentIndex"].as_i64().unwrap_or_default().max(0) as usize;
    let entries = history["entries"].as_array().map(Vec::as_slice).unwrap_or_default();
    let real = |entry: &Value| entry["url"] != "about:blank";
    let back = entries.iter().take(current).any(real);
    let forward = entries.iter().skip(current + 1).any(real);
    (back, forward)
}

/// Chrome's navigation error text (`net::ERR_…`) as the view explains it.
pub(crate) fn navigation_error(text: &str) -> Option<NavigationError> {
    let code = text.trim().trim_start_matches("net::");
    Some(match code {
        "ERR_ABORTED" => return None,
        "ERR_CONNECTION_REFUSED" | "ERR_ADDRESS_UNREACHABLE" | "ERR_CONNECTION_FAILED" => NavigationError::CannotConnect,
        "ERR_NAME_NOT_RESOLVED" | "ERR_NAME_RESOLUTION_FAILED" => NavigationError::HostNotFound,
        "ERR_TIMED_OUT" | "ERR_CONNECTION_TIMED_OUT" => NavigationError::TimedOut,
        "ERR_CONNECTION_RESET" | "ERR_CONNECTION_CLOSED" | "ERR_EMPTY_RESPONSE" | "ERR_INTERNET_DISCONNECTED" => {
            NavigationError::ConnectionLost
        }
        code if code.starts_with("ERR_CERT_") || code.starts_with("ERR_SSL_") => NavigationError::Certificate,
        _ => NavigationError::Other,
    })
}

/// The GPUI cursor for a CSS `cursor` value.
pub(crate) fn css_cursor(css: &str) -> CursorStyle {
    // A list (`url(x.cur), pointer`) falls back to its last keyword.
    let keyword = css.rsplit(',').next().unwrap_or(css).trim();
    match keyword {
        "pointer" => CursorStyle::PointingHand,
        "text" => CursorStyle::IBeam,
        "vertical-text" => CursorStyle::IBeamCursorForVerticalLayout,
        "crosshair" | "cell" => CursorStyle::Crosshair,
        "grab" | "move" | "all-scroll" => CursorStyle::OpenHand,
        "grabbing" => CursorStyle::ClosedHand,
        "not-allowed" | "no-drop" => CursorStyle::OperationNotAllowed,
        "col-resize" => CursorStyle::ResizeColumn,
        "row-resize" => CursorStyle::ResizeRow,
        "ew-resize" => CursorStyle::ResizeLeftRight,
        "e-resize" => CursorStyle::ResizeRight,
        "w-resize" => CursorStyle::ResizeLeft,
        "ns-resize" => CursorStyle::ResizeUpDown,
        "n-resize" => CursorStyle::ResizeUp,
        "s-resize" => CursorStyle::ResizeDown,
        "nwse-resize" | "nw-resize" | "se-resize" => CursorStyle::ResizeUpLeftDownRight,
        "nesw-resize" | "ne-resize" | "sw-resize" => CursorStyle::ResizeUpRightDownLeft,
        "copy" => CursorStyle::DragCopy,
        "alias" => CursorStyle::DragLink,
        _ => CursorStyle::Arrow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_errors_map_to_what_the_view_explains() {
        assert_eq!(navigation_error("net::ERR_CONNECTION_REFUSED"), Some(NavigationError::CannotConnect));
        assert_eq!(navigation_error("net::ERR_NAME_NOT_RESOLVED"), Some(NavigationError::HostNotFound));
        assert_eq!(navigation_error("net::ERR_CERT_AUTHORITY_INVALID"), Some(NavigationError::Certificate));
        assert_eq!(navigation_error("net::ERR_ABORTED"), None, "a navigation replaced by another");
        assert_eq!(navigation_error("net::ERR_BLOCKED_BY_CLIENT"), Some(NavigationError::Other));
    }

    #[test]
    fn history_skips_the_blank_start() {
        let history = |current: i64, urls: &[&str]| {
            json!({
                "currentIndex": current,
                "entries": urls.iter().enumerate().map(|(id, url)| json!({ "id": id, "url": url })).collect::<Vec<_>>(),
            })
        };
        assert_eq!(history_moves(&history(1, &["about:blank", "http://localhost:3000/"])), (false, false));
        assert_eq!(history_moves(&history(2, &["about:blank", "http://a/", "http://a/b"])), (true, false));
        assert_eq!(history_moves(&history(1, &["about:blank", "http://a/", "http://a/b"])), (false, true));
        assert_eq!(history_moves(&json!({})), (false, false));
    }

    #[test]
    fn css_cursors_map_to_gpui_cursors() {
        assert_eq!(css_cursor("pointer"), CursorStyle::PointingHand);
        assert_eq!(css_cursor("text"), CursorStyle::IBeam);
        assert_eq!(css_cursor("url(hand.cur), pointer"), CursorStyle::PointingHand);
        assert_eq!(css_cursor("default"), CursorStyle::Arrow);
        assert_eq!(css_cursor("zoom-in"), CursorStyle::Arrow);
    }
}
