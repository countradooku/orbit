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
}

impl Target {
    /// Opens a blank page, routes its events to `events` (screencast frames
    /// to a decoder that wakes `wake`), and sets it up for previewing at
    /// `css_size`.
    pub(crate) async fn open(
        browser: Arc<Browser>,
        css_size: (u32, u32),
        events: UnboundedSender<Event>,
        wake: UnboundedSender<()>,
    ) -> Result<Self> {
        let connection = browser.connection().clone();
        // A window per page: tabs of one window hide each other, and a
        // hidden page sends no frames.
        let created =
            connection.call(None, "Target.createTarget", json!({ "url": "about:blank", "newWindow": true })).await?;
        let id = created["targetId"].as_str().context("no target id")?.to_owned();
        // Until the page is a `Target` (which closes it when dropped), a
        // preview that goes away meanwhile must not leave it open.
        let unclaimed = Unclaimed { connection: connection.clone(), id: Some(id.clone()) };
        let attached =
            connection.call(None, "Target.attachToTarget", json!({ "targetId": id, "flatten": true })).await?;
        let session = attached["sessionId"].as_str().context("no session id")?.to_owned();

        let frames = Frames::start(wake);
        {
            let frames = frames.clone();
            let acks = connection.clone();
            let ack_session = session.clone();
            connection.subscribe(&session, move |event| {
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
        let target = Self { browser, id, session, frames };
        unclaimed.claim();
        let setup = [
            ("Page.enable", json!({})),
            ("Runtime.enable", json!({})),
            ("Page.addScriptToEvaluateOnNewDocument", json!({ "source": CURSOR_SCRIPT, "worldName": WORLD, "runImmediately": true })),
            ("Runtime.addBinding", json!({ "name": CURSOR_BINDING, "executionContextName": WORLD })),
            ("Page.setInterceptFileChooserDialog", json!({ "enabled": true })),
        ];
        for (method, params) in setup {
            target.call(method, params).await?;
        }
        target.resize(css_size, target.browser.scale()).await?;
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

    /// Lays the page out at `css_size`, rendered at `scale`.
    pub(crate) fn resize(&self, css_size: (u32, u32), scale: f32) -> impl Future<Output = Result<Value>> + Send + 'static + use<> {
        self.call("Emulation.setDeviceMetricsOverride", metrics(css_size, scale))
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
    connection: super::cdp::Connection,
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
            self.connection.send(None, "Target.closeTarget", json!({ "targetId": id }));
        }
    }
}

/// `Emulation.setDeviceMetricsOverride` parameters: a page `css_size` big,
/// rendered at `scale` device pixels per CSS pixel.
pub(crate) fn metrics((width, height): (u32, u32), scale: f32) -> Value {
    let (width, height) = (width.max(1), height.max(1));
    json!({
        "width": width,
        "height": height,
        "deviceScaleFactor": scale,
        "mobile": false,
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
        let connection = self.browser.connection();
        connection.unsubscribe(&self.session);
        connection.send(None, "Target.closeTarget", json!({ "targetId": self.id }));
    }
}
