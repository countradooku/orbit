//! Headless browser pages on the host, streamed to a client as a
//! screencast ([`HostCommand::Browser`](orbit_proto::HostCommand::Browser)).
//!
//! A client looking at a remote host can't open the host's `localhost` in
//! its own browser. The host runs the Chromium browser installed there,
//! headless, over the DevTools pipe (no debugging port, so no other process
//! can drive it), with a profile of its own in the data folder
//! (`host-browser`), never the user's. Each page sends JPEG screencast
//! frames; the newest one is kept, and a client pulls it with
//! [`HostBrowserCommand::Frame`] (waiting up to a second for a new one), so
//! a slow link never queues frames and no other client receives them. Input
//! goes back as `Input.dispatch*` calls.
//!
//! The browser starts with the first page and is stopped with the last. A
//! page nobody has asked a frame of for a minute is closed (the client went
//! away). Linux and macOS hosts only: the pipe is a pair of inherited
//! descriptors, which Windows has no equivalent of for a child process.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orbit_proto::{HostBrowserCommand, HostBrowserFrame, HostBrowserInput, HostBrowserReply, MouseKind, PointerButton, Reply};
use serde_json::{Value, json};

/// How long a page lives without a client asking for its frames.
pub const IDLE_PAGE: Duration = Duration::from_secs(60);
/// How long [`HostBrowserCommand::Frame`] waits for a new frame.
const FRAME_WAIT: Duration = Duration::from_secs(1);
/// How often the page's address, title and history are read again while
/// frames are asked for (a single-page app changes them without loading).
const STATE_EVERY: Duration = Duration::from_secs(2);

/// The host's headless pages.
#[derive(Default)]
pub struct HostBrowser {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    #[cfg(unix)]
    browser: Option<Running>,
    pages: HashMap<u64, Arc<Page>>,
    next_page: u64,
}

#[cfg(unix)]
struct Running {
    child: Option<std::process::Child>,
    connection: orbit_cdp::cdp::Connection,
}

#[cfg(unix)]
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            orbit_cdp::pipe::kill_group(child);
        }
        self.connection.close();
    }
}

struct Page {
    target: String,
    session: String,
    #[cfg(unix)]
    connection: orbit_cdp::cdp::Connection,
    latest: Mutex<Latest>,
    new_frame: tokio::sync::Notify,
}

#[derive(Default)]
struct Latest {
    frame: HostBrowserFrame,
    /// When a client last asked for a frame.
    asked: Option<Instant>,
    /// Whether the address, title or history may have changed.
    state_dirty: bool,
    state_read: Option<Instant>,
}

type Result<T> = std::result::Result<T, String>;

impl HostBrowser {
    /// Runs `command`; `data_dir` is the host's data folder.
    pub async fn command(self: Arc<Self>, command: HostBrowserCommand, data_dir: PathBuf) -> Result<Reply> {
        self.close_idle();
        let reply = |reply| Ok(Reply::Host(orbit_proto::HostReply::Browser(reply)));
        match command {
            HostBrowserCommand::Open { url, width, height, scale_percent } => {
                let page = self.open(&url, width, height, scale_percent, &data_dir).await?;
                reply(HostBrowserReply::Opened { page })
            }
            HostBrowserCommand::Frame { page, after } => {
                let page = self.page(page)?;
                reply(HostBrowserReply::Frame(page.next_frame(after).await.map(Box::new)))
            }
            HostBrowserCommand::Input { page, input } => {
                let page = self.page(page)?;
                let (method, params) = input_call(&input);
                page.call(method, params).await?;
                Ok(Reply::Done)
            }
            HostBrowserCommand::Navigate { page, url } => {
                self.page(page)?.call("Page.navigate", json!({ "url": url })).await?;
                Ok(Reply::Done)
            }
            HostBrowserCommand::Back { page } => self.page(page)?.go(-1).await.map(|()| Reply::Done),
            HostBrowserCommand::Forward { page } => self.page(page)?.go(1).await.map(|()| Reply::Done),
            HostBrowserCommand::Reload { page } => {
                self.page(page)?.call("Page.reload", json!({})).await?;
                Ok(Reply::Done)
            }
            HostBrowserCommand::Resize { page, width, height, scale_percent } => {
                self.page(page)?.size(width, height, scale_percent).await?;
                Ok(Reply::Done)
            }
            HostBrowserCommand::Close { page } => {
                self.close(page);
                Ok(Reply::Done)
            }
        }
    }

    /// How many pages are open.
    pub fn pages(&self) -> usize {
        self.lock().pages.len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn page(&self, id: u64) -> Result<Arc<Page>> {
        self.lock().pages.get(&id).cloned().ok_or_else(|| "That page is closed.".to_owned())
    }

    /// Closes pages nobody has looked at for [`IDLE_PAGE`].
    fn close_idle(&self) {
        let idle: Vec<u64> = self
            .lock()
            .pages
            .iter()
            .filter(|(_, page)| page.lock().asked.is_some_and(|at| at.elapsed() > IDLE_PAGE))
            .map(|(id, _)| *id)
            .collect();
        for id in idle {
            self.close(id);
        }
    }

    fn close(&self, id: u64) {
        let mut inner = self.lock();
        let Some(page) = inner.pages.remove(&id) else { return };
        #[cfg(unix)]
        {
            page.connection.unsubscribe(&page.session);
            page.connection.send(None, "Target.closeTarget", json!({ "targetId": page.target }));
            if inner.pages.is_empty() {
                // The last page: the browser goes too.
                inner.browser = None;
            }
        }
        let _ = page;
    }

    #[cfg(not(unix))]
    async fn open(&self, _: &str, _: u32, _: u32, _: u16, _: &Path) -> Result<u64> {
        Err("The host's browser runs on Linux and macOS hosts.".into())
    }

    #[cfg(unix)]
    async fn open(&self, url: &str, width: u32, height: u32, scale_percent: u16, data_dir: &Path) -> Result<u64> {
        let connection = self.browser(data_dir)?;
        let created = connection
            .call(None, "Target.createTarget", json!({ "url": "about:blank" }))
            .await
            .map_err(|e| format!("Couldn’t open a page in the host's browser: {e:#}"))?;
        let target = created["targetId"].as_str().ok_or("The browser made no page.")?.to_owned();
        let attached = connection
            .call(None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true }))
            .await
            .map_err(|e| format!("Couldn’t attach to the page: {e:#}"))?;
        let session = attached["sessionId"].as_str().ok_or("The browser gave no session.")?.to_owned();
        let page = Arc::new(Page {
            target,
            session: session.clone(),
            connection: connection.clone(),
            latest: Mutex::new(Latest { asked: Some(Instant::now()), state_dirty: true, ..Default::default() }),
            new_frame: tokio::sync::Notify::new(),
        });
        {
            let weak = Arc::downgrade(&page);
            let acks = connection.clone();
            connection.subscribe(&session, move |event| {
                let Some(page) = weak.upgrade() else { return };
                if event.method == "Page.screencastFrame" {
                    // Acknowledged at once, so the browser renders the next one.
                    acks.notify(Some(&page.session), "Page.screencastFrameAck", json!({ "sessionId": event.params["sessionId"] }));
                }
                page.on_event(&event.method, &event.params);
            });
        }
        let id = {
            let mut inner = self.lock();
            inner.next_page += 1;
            let id = inner.next_page;
            inner.pages.insert(id, page.clone());
            id
        };
        let started = async {
            page.call("Page.enable", json!({})).await?;
            page.size(width, height, scale_percent).await?;
            page.call("Page.navigate", json!({ "url": url })).await
        };
        if let Err(error) = started.await {
            self.close(id);
            return Err(error);
        }
        Ok(id)
    }

    /// The running browser, started with its own profile if none is.
    #[cfg(unix)]
    fn browser(&self, data_dir: &Path) -> Result<orbit_cdp::cdp::Connection> {
        let mut inner = self.lock();
        if let Some(running) = &inner.browser
            && !running.connection.is_closed()
        {
            return Ok(running.connection.clone());
        }
        let program = orbit_cdp::discover::find(&orbit_cdp::discover::Search::from_env())
            .ok_or("No Chromium browser (Chrome, Chromium, Brave or Edge) is installed on the host.")?;
        let profile = data_dir.join("host-browser");
        std::fs::create_dir_all(&profile).map_err(|e| format!("Couldn’t make {}: {e}", profile.display()))?;
        let mut command = std::process::Command::new(program);
        command
            .args(arguments(&profile))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // Started from a worker thread that may end: no death signal; the
        // browser quits when the host does (its pipe closes).
        let (child, connection) = orbit_cdp::pipe::spawn(command, "orbit-host-browser", false)
            .map_err(|e| format!("Couldn’t start the host's browser: {e:#}"))?;
        inner.browser = Some(Running { child: Some(child), connection: connection.clone() });
        Ok(connection)
    }
}

/// The browser's command line: headless, piped, its own profile, nothing
/// that phones home or asks anything.
pub fn arguments(profile: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
        "--headless=new",
        "--remote-debugging-pipe",
        "--no-startup-window",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-extensions",
        "--disable-sync",
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-domain-reliability",
        "--disable-breakpad",
        "--no-pings",
    ]
    .iter()
    .map(|a| (*a).to_owned())
    .collect();
    args.push(format!("--user-data-dir={}", profile.display()));
    // Never ask for the login keyring or keychain.
    args.push(if cfg!(target_os = "macos") { "--use-mock-keychain" } else { "--password-store=basic" }.to_owned());
    args
}

impl Page {
    fn lock(&self) -> std::sync::MutexGuard<'_, Latest> {
        self.latest.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(unix)]
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.connection.call(Some(&self.session), method, params).await.map_err(|e| format!("{method}: {e:#}"))
    }

    #[cfg(not(unix))]
    async fn call(&self, method: &str, _: Value) -> Result<Value> {
        Err(format!("{method}: no browser"))
    }

    /// What the page's events change.
    fn on_event(&self, method: &str, params: &Value) {
        match method {
            "Page.screencastFrame" => {
                let Some(jpeg) = params["data"].as_str().and_then(decode_base64) else { return };
                let (width, height) = jpeg_size(&jpeg).unwrap_or_default();
                {
                    let mut latest = self.lock();
                    latest.frame.seq += 1;
                    latest.frame.jpeg = jpeg;
                    latest.frame.width = width;
                    latest.frame.height = height;
                }
                self.new_frame.notify_waiters();
            }
            "Page.frameStartedLoading" | "Page.frameStoppedLoading" if params["frameId"] == json!(self.target) => {
                let mut latest = self.lock();
                latest.frame.loading = method == "Page.frameStartedLoading";
                latest.state_dirty = true;
            }
            "Page.frameNavigated" | "Page.navigatedWithinDocument" | "Page.loadEventFired" => {
                self.lock().state_dirty = true;
            }
            _ => {}
        }
    }

    /// The newest frame if newer than `after`, waiting up to
    /// [`FRAME_WAIT`] for one; with the page's address, title and history.
    async fn next_frame(&self, after: u64) -> Option<HostBrowserFrame> {
        self.lock().asked = Some(Instant::now());
        self.refresh_state().await;
        let newer = || {
            let latest = self.lock();
            (latest.frame.seq > after).then(|| latest.frame.clone())
        };
        if let Some(frame) = newer() {
            return Some(frame);
        }
        let waiting = self.new_frame.notified();
        if let Some(frame) = newer() {
            return Some(frame);
        }
        let _ = tokio::time::timeout(FRAME_WAIT, waiting).await;
        newer()
    }

    /// Reads the address, title and history when they may have changed.
    async fn refresh_state(&self) {
        let due = {
            let latest = self.lock();
            latest.state_dirty || latest.state_read.is_none_or(|at| at.elapsed() > STATE_EVERY)
        };
        if !due {
            return;
        }
        let Ok(history) = self.call("Page.getNavigationHistory", json!({})).await else { return };
        let state = history_state(&history);
        let mut latest = self.lock();
        latest.state_dirty = false;
        latest.state_read = Some(Instant::now());
        if let Some((url, title, back, forward)) = state {
            latest.frame.url = url;
            latest.frame.title = title;
            latest.frame.can_go_back = back;
            latest.frame.can_go_forward = forward;
        }
    }

    /// Goes back (`-1`) or forward (`1`) in the page's history.
    async fn go(&self, step: i64) -> Result<()> {
        let history = self.call("Page.getNavigationHistory", json!({})).await?;
        let current = history["currentIndex"].as_i64().unwrap_or(0);
        let Some(entry) = history["entries"].get((current + step).max(0) as usize).filter(|_| current + step >= 0) else {
            return Ok(());
        };
        self.call("Page.navigateToHistoryEntry", json!({ "entryId": entry["id"] })).await.map(drop)
    }

    /// Lays the page out at `width` × `height` CSS pixels and scale, and
    /// (re)starts its screencast at that size in device pixels.
    async fn size(&self, width: u32, height: u32, scale_percent: u16) -> Result<()> {
        let (width, height) = (width.clamp(64, 4096), height.clamp(64, 4096));
        let scale = f64::from(scale_percent.clamp(50, 400)) / 100.;
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": width, "height": height, "deviceScaleFactor": scale, "mobile": false }),
        )
        .await?;
        let _ = self.call("Page.stopScreencast", json!({})).await;
        self.call(
            "Page.startScreencast",
            json!({
                "format": "jpeg",
                "quality": 80,
                "maxWidth": (f64::from(width) * scale).round() as u32,
                "maxHeight": (f64::from(height) * scale).round() as u32,
                "everyNthFrame": 1,
            }),
        )
        .await
        .map(drop)
    }
}

/// The address, title and whether there is history back and forward, from
/// `Page.getNavigationHistory`.
pub fn history_state(history: &Value) -> Option<(String, String, bool, bool)> {
    let entries = history["entries"].as_array()?;
    let current = usize::try_from(history["currentIndex"].as_i64()?).ok()?;
    let entry = entries.get(current)?;
    Some((
        entry["url"].as_str().unwrap_or_default().to_owned(),
        entry["title"].as_str().unwrap_or_default().to_owned(),
        current > 0,
        current + 1 < entries.len(),
    ))
}

/// The DevTools Protocol call for a piece of input.
pub fn input_call(input: &HostBrowserInput) -> (&'static str, Value) {
    match input {
        HostBrowserInput::Mouse { kind, x, y, button, clicks, modifiers } => {
            let kind = match kind {
                MouseKind::Press => "mousePressed",
                MouseKind::Release => "mouseReleased",
                MouseKind::Move => "mouseMoved",
            };
            let button = match button {
                PointerButton::None => "none",
                PointerButton::Left => "left",
                PointerButton::Middle => "middle",
                PointerButton::Right => "right",
            };
            (
                "Input.dispatchMouseEvent",
                json!({ "type": kind, "x": x, "y": y, "button": button, "clickCount": clicks, "modifiers": modifiers }),
            )
        }
        HostBrowserInput::Wheel { x, y, dx, dy, modifiers } => (
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "modifiers": modifiers }),
        ),
        HostBrowserInput::Key { down, key, code, key_code, text, modifiers } => {
            let mut params = json!({
                "type": if !*down { "keyUp" } else if text.is_empty() { "rawKeyDown" } else { "keyDown" },
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": key_code,
                "modifiers": modifiers,
            });
            if *down && !text.is_empty() {
                params["text"] = json!(text);
            }
            ("Input.dispatchKeyEvent", params)
        }
        HostBrowserInput::Text(text) => ("Input.insertText", json!({ "text": text })),
    }
}

fn decode_base64(data: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(data).ok()
}

/// A JPEG's size, from its first start-of-frame segment.
pub fn jpeg_size(jpeg: &[u8]) -> Option<(u32, u32)> {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut at = 2;
    while at + 4 <= jpeg.len() {
        if jpeg[at] != 0xFF {
            return None;
        }
        let marker = jpeg[at + 1];
        let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
        // SOF0 to SOF15, except DHT (C4), JPG (C8) and DAC (CC).
        if (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker) {
            let segment = jpeg.get(at + 4..at + 9)?;
            let height = u16::from_be_bytes([segment[1], segment[2]]);
            let width = u16::from_be_bytes([segment[3], segment[4]]);
            return Some((u32::from(width), u32::from(height)));
        }
        at += 2 + length;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_becomes_devtools_calls() {
        let press = HostBrowserInput::Mouse {
            kind: MouseKind::Press,
            x: 10,
            y: 20,
            button: PointerButton::Left,
            clicks: 1,
            modifiers: 8,
        };
        assert_eq!(
            input_call(&press),
            (
                "Input.dispatchMouseEvent",
                json!({ "type": "mousePressed", "x": 10, "y": 20, "button": "left", "clickCount": 1, "modifiers": 8 })
            )
        );
        let (_, wheel) = input_call(&HostBrowserInput::Wheel { x: 1, y: 2, dx: 0, dy: -40, modifiers: 0 });
        assert_eq!(wheel["type"], "mouseWheel");
        assert_eq!(wheel["deltaY"], -40);
        let key = |down: bool, text: &str| {
            input_call(&HostBrowserInput::Key {
                down,
                key: "a".into(),
                code: "KeyA".into(),
                key_code: 65,
                text: text.into(),
                modifiers: 0,
            })
            .1
        };
        assert_eq!(key(true, "a")["type"], "keyDown");
        assert_eq!(key(true, "a")["text"], "a");
        assert_eq!(key(true, "")["type"], "rawKeyDown");
        assert!(key(false, "a").get("text").is_none());
        assert_eq!(input_call(&HostBrowserInput::Text("héllo".into())), ("Input.insertText", json!({ "text": "héllo" })));
    }

    #[test]
    fn history_gives_the_address_title_and_both_directions() {
        let history = json!({ "currentIndex": 1, "entries": [
            { "id": 1, "url": "http://a/", "title": "A" },
            { "id": 2, "url": "http://b/", "title": "B" },
            { "id": 3, "url": "http://c/", "title": "C" },
        ]});
        assert_eq!(history_state(&history), Some(("http://b/".into(), "B".into(), true, true)));
        let first = json!({ "currentIndex": 0, "entries": [{ "id": 1, "url": "about:blank", "title": "" }] });
        assert_eq!(history_state(&first), Some(("about:blank".into(), String::new(), false, false)));
        assert_eq!(history_state(&json!({})), None);
    }

    #[test]
    fn jpeg_sizes_come_from_the_frame_header() {
        // SOI, an APP0 segment, then SOF0 with height 600 and width 800.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        jpeg.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x02, 0x58, 0x03, 0x20]);
        assert_eq!(jpeg_size(&jpeg), Some((800, 600)));
        assert_eq!(jpeg_size(b"\x89PNG"), None);
        assert_eq!(jpeg_size(&[0xFF, 0xD8]), None);
    }

    #[test]
    fn the_browser_runs_headless_on_the_pipe_with_its_own_profile() {
        let args = arguments(Path::new("/data/host-browser"));
        assert!(args.contains(&"--remote-debugging-pipe".to_owned()));
        assert!(args.contains(&"--user-data-dir=/data/host-browser".to_owned()));
        assert!(!args.iter().any(|a| a.starts_with("--remote-debugging-port")));
    }

    /// A real browser: a page opens, sends frames, takes a click that
    /// changes its title, and closes with the browser. Skipped when no
    /// Chromium browser is installed.
    #[cfg(unix)]
    #[test]
    fn pages_stream_frames_and_take_input() {
        if orbit_cdp::discover::find(&orbit_cdp::discover::Search::from_env()).is_none() {
            eprintln!("skipped: no Chromium browser");
            return;
        }
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let data = tempfile::tempdir().unwrap();
        let browser = Arc::new(HostBrowser::default());
        let html = "<title>Before</title><button style='position:fixed;left:0;top:0;width:200px;height:100px' onclick=\"document.title='After'\">Go</button>";
        let url = format!("data:text/html,{}", html.replace(' ', "%20").replace('#', "%23"));
        runtime.block_on(async {
            let run = |command| browser.clone().command(command, data.path().to_owned());
            let Ok(Reply::Host(orbit_proto::HostReply::Browser(HostBrowserReply::Opened { page }))) =
                run(HostBrowserCommand::Open { url, width: 400, height: 300, scale_percent: 100 }).await
            else {
                panic!("no page");
            };
            // Frames arrive, sized for the viewport.
            let mut frame = None;
            for _ in 0..20 {
                if let Ok(Reply::Host(orbit_proto::HostReply::Browser(HostBrowserReply::Frame(Some(f))))) =
                    run(HostBrowserCommand::Frame { page, after: 0 }).await
                {
                    frame = Some(f);
                    break;
                }
            }
            let frame = frame.expect("a frame");
            assert!(frame.seq >= 1 && frame.jpeg.starts_with(&[0xFF, 0xD8]));
            assert_eq!((frame.width, frame.height), (400, 300));
            // A click changes the title, which the next frames report.
            for kind in [MouseKind::Press, MouseKind::Release] {
                let input =
                    HostBrowserInput::Mouse { kind, x: 50, y: 50, button: PointerButton::Left, clicks: 1, modifiers: 0 };
                run(HostBrowserCommand::Input { page, input }).await.unwrap();
            }
            let mut title = String::new();
            let mut seq = 0;
            for _ in 0..20 {
                if let Ok(Reply::Host(orbit_proto::HostReply::Browser(HostBrowserReply::Frame(Some(f))))) =
                    run(HostBrowserCommand::Frame { page, after: seq }).await
                {
                    seq = f.seq;
                    title = f.title.clone();
                }
                if title == "After" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                browser.lock().pages[&page].lock().state_dirty = true;
            }
            assert_eq!(title, "After");
            run(HostBrowserCommand::Close { page }).await.unwrap();
            assert_eq!(browser.pages(), 0);
            assert!(run(HostBrowserCommand::Frame { page, after: 0 }).await.is_err());
        });
    }
}
