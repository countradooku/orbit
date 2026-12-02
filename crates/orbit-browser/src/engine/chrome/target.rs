//! One page in the shared browser, with no GPUI in it: the session, its
//! frames, and the commands a preview sends.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use futures::channel::mpsc::UnboundedSender;
use serde_json::{Value, json};

use super::cdp::Event;
use super::frames::{FrameMetadata, Frames};
use super::process::Browser;

/// The isolated world Orbit's helper script runs in, apart from the page's own.
pub(crate) const WORLD: &str = "orbit";
/// The function the helper script calls with the cursor the page shows.
pub(crate) const CURSOR_BINDING: &str = "orbitCursor";

/// Reports the CSS cursor under the pointer when it changes. Runs in an
/// isolated world, so the page can't see it and it can't break the page.
const CURSOR_SCRIPT: &str = r#"(() => {
  let last = '';
  const editable = (el) => el.isContentEditable
    || (el.tagName === 'TEXTAREA')
    || (el.tagName === 'INPUT' && !/^(button|checkbox|color|file|hidden|image|radio|range|reset|submit)$/i.test(el.type));
  const cursorFor = (el) => {
    if (!(el instanceof Element)) return 'default';
    const css = getComputedStyle(el).cursor;
    if (css && css !== 'auto') return css;
    if (editable(el)) return 'text';
    if (el.closest('a[href]')) return 'pointer';
    for (const node of el.childNodes) {
      if (node.nodeType === 3 && node.textContent.trim()) return 'text';
    }
    return 'default';
  };
  const report = (event) => {
    const cursor = cursorFor(event.target);
    if (cursor !== last) {
      last = cursor;
      try { orbitCursor(cursor); } catch (_) {}
    }
  };
  addEventListener('mouseover', report, true);
  addEventListener('mousedown', report, true);
  addEventListener('mouseup', report, true);
})();"#;

/// A page target and its session.
pub(crate) struct Target {
    browser: Arc<Browser>,
    id: String,
    session: String,
    frames: Arc<Frames>,
    /// The browser window the page is in, moved between the virtual screens
    /// to change its device scale.
    window: Option<i64>,
    /// The scale of the screen that window is on.
    on_scale: std::sync::Mutex<f32>,
}

impl Target {
    /// Opens a blank page, routes its events to `events` (screencast frames
    /// to a decoder that wakes `wake`), and sets it up for previewing at
    /// `css_size`, rendered at `scale` device pixels per CSS pixel.
    pub(crate) async fn open(
        browser: Arc<Browser>,
        css_size: (u32, u32),
        scale: f32,
        events: UnboundedSender<Event>,
        wake: UnboundedSender<()>,
    ) -> Result<Self> {
        let connection = browser.connection().clone();
        // A window per page: tabs of one window hide each other, and a
        // hidden page sends no frames.
        browser.creating();
        let created = connection.call(None, "Target.createTarget", json!({ "url": "about:blank", "newWindow": true })).await;
        let id = match created.and_then(|c| c["targetId"].as_str().map(str::to_owned).context("no target id")) {
            Ok(id) => id,
            Err(err) => {
                browser.creation_failed();
                return Err(err);
            }
        };
        browser.adopt(&id);
        Self::attach(browser, id, css_size, scale, events, wake).await
    }

    /// Takes over the page `id` that Chrome made (one this browser has
    /// [adopted](Browser::adopt), such as the developer tools it opened for
    /// a preview), set up as [`Self::open`] sets up a new one. It is closed
    /// when the target is dropped.
    pub(crate) async fn attach(
        browser: Arc<Browser>,
        id: String,
        css_size: (u32, u32),
        scale: f32,
        events: UnboundedSender<Event>,
        wake: UnboundedSender<()>,
    ) -> Result<Self> {
        let connection = browser.connection().clone();
        // Until the page is a `Target` (which closes it when dropped), a
        // preview that goes away meanwhile must not leave it open.
        let unclaimed = Unclaimed { browser: browser.clone(), id: Some(id.clone()) };
        let attached =
            connection.call(None, "Target.attachToTarget", json!({ "targetId": id, "flatten": true })).await?;
        let session = attached["sessionId"].as_str().context("no session id")?.to_owned();

        let frames = Frames::start(wake);
        {
            let frames = frames.clone();
            let acks = connection.clone();
            let ack_session = session.clone();
            let passkeys = super::passkeys::file(browser.profile());
            connection.subscribe(&session, move |event| {
                if event.method == "WebAuthn.credentialAdded" || event.method == "WebAuthn.credentialAsserted" {
                    super::passkeys::keep(&passkeys, &event.params["credential"]);
                    return;
                }
                if event.method == "Page.screencastFrame" {
                    // Acknowledged at once so Chrome renders the next frame
                    // while this one decodes.
                    let frame = event.params["sessionId"].clone();
                    acks.notify(Some(&ack_session), "Page.screencastFrameAck", json!({ "sessionId": frame }));
                    let data = event.params["data"].as_str().unwrap_or_default().to_owned();
                    frames.push(data, FrameMetadata::parse(&event.params["metadata"]));
                } else {
                    let _ = events.unbounded_send(event);
                }
            });
        }
        let window = connection
            .call(None, "Browser.getWindowForTarget", json!({ "targetId": id }))
            .await
            .ok()
            .and_then(|w| w["windowId"].as_i64());
        // New windows open on the primary screen.
        let on_scale = std::sync::Mutex::new(browser.primary_screen().scale);
        let target = Self { browser, id, session, frames, window, on_scale };
        unclaimed.claim();
        let setup = [
            ("Page.enable", json!({})),
            ("Runtime.enable", json!({})),
            ("Page.addScriptToEvaluateOnNewDocument", json!({ "source": CURSOR_SCRIPT, "worldName": WORLD, "runImmediately": true })),
            ("Runtime.addBinding", json!({ "name": CURSOR_BINDING, "executionContextName": WORLD })),
            ("Runtime.addBinding", json!({ "name": super::super::PAGE_BINDING })),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": super::super::page_script(super::super::CHROME_SEND), "runImmediately": true }),
            ),
            ("Page.setInterceptFileChooserDialog", json!({ "enabled": true })),
        ];
        for (method, params) in setup {
            target.call(method, params).await?;
        }
        // Passkeys: a platform authenticator that keeps them in the profile.
        super::passkeys::attach(&target).await;
        target.place(css_size, scale);
        target.resize(css_size, scale).await?;
        target
            .call("Page.startScreencast", super::screencast_params())
            .await?;
        Ok(target)
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn browser(&self) -> &Arc<Browser> {
        &self.browser
    }

    pub(crate) fn frames(&self) -> &Arc<Frames> {
        &self.frames
    }

    /// Sends a command to the page and waits for its reply.
    pub(crate) fn call(&self, method: &str, params: Value) -> impl Future<Output = Result<Value>> + Send + 'static + use<> {
        self.browser.connection().call(Some(&self.session), method, params)
    }

    /// Sends a command to the page; an error is logged.
    pub(crate) fn send(&self, method: &str, params: Value) {
        self.browser.connection().send(Some(&self.session), method, params);
    }

    /// Sends a command to the page and forgets it (input, many per second).
    pub(crate) fn notify(&self, method: &str, params: Value) {
        self.browser.connection().notify(Some(&self.session), method, params);
    }

    /// Lays the page out at `css_size`, rendered at `scale` (that of the
    /// screen [`Self::place`] put it on).
    pub(crate) fn resize(&self, css_size: (u32, u32), scale: f32) -> impl Future<Output = Result<Value>> + Send + 'static + use<> {
        self.call("Emulation.setDeviceMetricsOverride", metrics(css_size, self.browser.screen_for(scale).scale, false))
    }

    /// Moves the page's window to the virtual screen of `scale`, where
    /// Chrome renders it that sharp, and sizes it as the page (a screencast
    /// shows no more than its window). Sent before the metrics that go with
    /// it.
    pub(crate) fn place(&self, css_size: (u32, u32), scale: f32) {
        let Some(window) = self.window else { return };
        let screen = self.browser.screen_for(scale);
        let mut on_scale = self.on_scale.lock().unwrap_or_else(|e| e.into_inner());
        let bounds = window_bounds(screen, *on_scale, css_size);
        *on_scale = screen.scale;
        self.browser.connection().send(None, "Browser.setWindowBounds", json!({ "windowId": window, "bounds": bounds }));
    }

    /// [`Self::place`] then [`Self::resize`], without waiting; `mobile`
    /// lays the page out as a phone's or tablet's browser would.
    pub(crate) fn set_metrics(&self, css_size: (u32, u32), scale: f32, mobile: bool) {
        self.place(css_size, scale);
        self.send("Emulation.setDeviceMetricsOverride", metrics(css_size, self.browser.screen_for(scale).scale, mobile));
    }

    /// A handle for tasks: it sends to this page while the page exists.
    pub(crate) fn handle(&self) -> Handle {
        Handle { connection: self.browser.connection().clone(), session: self.session.clone() }
    }

    #[cfg(test)]
    /// Loads `url`; resolves with Chrome's error text when it couldn't.
    pub(crate) async fn navigate(&self, url: &str) -> Result<Option<String>> {
        let reply = self.call("Page.navigate", json!({ "url": url })).await?;
        Ok(reply.get("errorText").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned))
    }

    #[cfg(test)]
    /// Runs `expression` in the page and returns its value.
    pub(crate) async fn evaluate(&self, expression: &str) -> Result<Value> {
        let reply = self
            .call("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }))
            .await?;
        if let Some(exception) = reply.get("exceptionDetails") {
            anyhow::bail!("{}", exception["exception"]["description"].as_str().unwrap_or("the script failed"));
        }
        Ok(reply["result"]["value"].clone())
    }
}

/// A page created for a preview that isn't a [`Target`] yet: closed if
/// dropped before it is claimed.
struct Unclaimed {
    browser: Arc<Browser>,
    id: Option<String>,
}

impl Unclaimed {
    fn claim(mut self) {
        self.id = None;
    }
}

impl Drop for Unclaimed {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.browser.forget(&id);
            self.browser.connection().send(None, "Target.closeTarget", json!({ "targetId": id }));
        }
    }
}

/// `Browser.setWindowBounds` bounds that put a `css_size` window on
/// `screen`, from a screen of scale `from`. Headless Chrome reads them in
/// CSS pixels of the screen the window is on now (device pixels divided by
/// that screen's scale). The window goes a little inside the screen.
pub(crate) fn window_bounds(screen: super::process::Screen, from: f32, (width, height): (u32, u32)) -> Value {
    let convert = |css: f32| (css * screen.scale / from).round() as i32;
    let left = ((screen.left() as f32 + 100. * screen.scale) / from).round() as i32;
    json!({ "left": left, "top": convert(100.), "width": convert(width.max(1) as f32), "height": convert(height.max(1) as f32) })
}

/// `Emulation.setDeviceMetricsOverride` parameters: a page `css_size` big,
/// rendered at `scale` device pixels per CSS pixel, as a desktop or (with
/// `mobile`) a mobile browser lays it out.
pub(crate) fn metrics((width, height): (u32, u32), scale: f32, mobile: bool) -> Value {
    let (width, height) = (width.max(1), height.max(1));
    json!({
        "width": width,
        "height": height,
        "deviceScaleFactor": scale,
        "mobile": mobile,
        "screenWidth": width,
        "screenHeight": height,
    })
}

/// A page's session, for tasks that outlive a borrow of the [`Target`].
/// Commands to a closed page fail.
#[derive(Clone)]
pub(crate) struct Handle {
    connection: super::cdp::Connection,
    session: String,
}

impl Handle {
    pub(crate) fn call(&self, method: &str, params: Value) -> impl Future<Output = Result<Value>> + Send + 'static + use<> {
        self.connection.call(Some(&self.session), method, params)
    }

    pub(crate) fn send(&self, method: &str, params: Value) {
        self.connection.send(Some(&self.session), method, params);
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        self.frames.close();
        self.browser.forget(&self.id);
        let connection = self.browser.connection();
        connection.unsubscribe(&self.session);
        connection.send(None, "Target.closeTarget", json!({ "targetId": self.id }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::chrome::process::Screen;

    #[test]
    fn a_window_is_placed_in_the_coordinates_of_the_screen_it_leaves() {
        // The 2× screen starts at 20 000 CSS pixels (40 000 device pixels).
        let two = Screen { origin: 20_000, scale: 2. };
        // From the primary screen (scale 1), device pixels are CSS pixels.
        assert_eq!(window_bounds(two, 1., (400, 300)), json!({ "left": 40_200, "top": 200, "width": 800, "height": 600 }));
        // From a 2× screen to another 2× one: its own CSS pixels.
        assert_eq!(window_bounds(two, 2., (400, 300)), json!({ "left": 20_100, "top": 100, "width": 400, "height": 300 }));
        // From 2× to 1.5×.
        let one_and_a_half = Screen { origin: 10_000, scale: 1.5 };
        assert_eq!(window_bounds(one_and_a_half, 2., (400, 300))["left"], 7_575);
    }
}
