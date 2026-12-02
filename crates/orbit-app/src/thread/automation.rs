//! Agent browser automation: `orbit browser …` (and the `browser_*` MCP
//! tools) drive a thread's preview in this window.
//!
//! * **Transport**: a loopback port with a fresh token, written owner-only
//!   to `<data>/preview-automation.json` ([`orbit_cli::browser`] reads it);
//!   one JSON line per request and per reply.
//! * **Tab ownership**: the agent works in a tab of its own, marked in the
//!   tab strip ([`BrowserTabs::agent_tab`]); the user's tabs are left alone.
//! * **Cursor overlay**: a pointer labelled "Agent" shows where it clicks.
//! * Looking, clicking, typing, keys and script go through Chrome's DevTools
//!   Protocol, so they need the Chrome engine; opening pages works with any.
//!
//! [`BrowserTabs::agent_tab`]: orbit_browser::BrowserTabs::agent_tab

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::{mpsc, oneshot};
use gpui_kit::*;
use orbit_browser::{BrowserView, DevToolsSession};
use orbit_proto::ThreadId;
use serde_json::{Value, json};

use super::ThreadView;

/// The file the CLI reads to reach this window.
pub const FILE: &str = "preview-automation.json";

/// How long a page may take to load before `open` answers anyway.
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);

/// The thread views that can be driven, and their windows.
#[derive(Default)]
struct Views(HashMap<ThreadId, (WeakEntity<ThreadView>, AnyWindowHandle)>);

impl Global for Views {}

/// Lets `thread`'s preview be driven.
pub fn register(thread: ThreadId, view: WeakEntity<ThreadView>, window: AnyWindowHandle, cx: &mut App) {
    let views = cx.default_global::<Views>();
    views.0.retain(|_, (v, _)| v.upgrade().is_some());
    views.0.insert(thread, (view, window));
}

type Request = (Value, oneshot::Sender<Value>);

/// Listens for the CLI on loopback and writes where to `data_dir`.
pub fn start(data_dir: &Path, cx: &mut App) {
    let listener = match std::net::TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(err) => {
            log::warn!("no preview automation: {err}");
            return;
        }
    };
    let Ok(port) = listener.local_addr().map(|a| a.port()) else { return };
    let token = orbit_core::status::new_token();
    let info = json!({ "port": port, "token": token, "pid": std::process::id() });
    if let Err(err) = orbit_core::private_fs::write(&data_dir.join(FILE), info.to_string().as_bytes()) {
        log::warn!("no preview automation: {err}");
        return;
    }
    let (requests_tx, mut requests) = mpsc::unbounded::<Request>();
    std::thread::Builder::new()
        .name("preview-automation".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let (requests, token) = (requests_tx.clone(), token.clone());
                std::thread::spawn(move || serve(stream, &token, &requests));
            }
        })
        .ok();
    cx.spawn(async move |cx| {
        while let Some((request, reply)) = requests.next().await {
            let cx = cx.clone();
            cx.spawn(async move |cx| {
                let answer = match handle(request, cx).await {
                    Ok(result) => json!({ "ok": true, "result": result }),
                    Err(error) => json!({ "ok": false, "error": error }),
                };
                let _ = reply.send(answer);
            })
            .detach();
        }
    })
    .detach();
}

/// One connection: a request line, checked, answered.
fn serve(stream: std::net::TcpStream, token: &str, requests: &mpsc::UnboundedSender<Request>) {
    let Ok(mut write) = stream.try_clone() else { return };
    let mut line = String::new();
    if BufReader::new(stream).read_line(&mut line).is_err() {
        return;
    }
    let answer = match serde_json::from_str::<Value>(line.trim()) {
        Ok(request) if request["token"].as_str() == Some(token) => {
            let (tx, rx) = oneshot::channel();
            if requests.unbounded_send((request, tx)).is_err() {
                return;
            }
            futures::executor::block_on(rx).unwrap_or_else(|_| json!({ "ok": false, "error": "Orbit is closing." }))
        }
        _ => json!({ "ok": false, "error": "Not allowed." }),
    };
    let _ = writeln!(write, "{answer}");
}

/// The thread a request names, else the one on screen.
fn thread_view(request: &Value, cx: &App) -> Result<(Entity<ThreadView>, AnyWindowHandle), String> {
    let views = cx.try_global::<Views>().ok_or("No thread is open in Orbit.")?;
    let thread = match request["thread"].as_str() {
        Some(text) => text.parse::<ThreadId>().map_err(|_| format!("There is no thread “{text}”."))?,
        None => crate::snapshot::shown_thread(cx).ok_or("Open a thread in Orbit, or name one with --thread.")?,
    };
    let (view, window) = views.0.get(&thread).ok_or("That thread isn’t open in the Orbit window.")?;
    Ok((view.upgrade().ok_or("That thread was closed.")?, *window))
}

async fn handle(request: Value, cx: &mut AsyncApp) -> Result<Value, String> {
    let tool = request["tool"].as_str().unwrap_or_default().to_owned();
    let args = request["args"].clone();
    let (thread, window) = cx.update(|cx| thread_view(&request, cx))?;
    if tool == "tabs" {
        return cx.update(|cx| {
            let tabs = thread.read(cx).browser_tabs().map(|t| t.read(cx).tab_list(cx)).unwrap_or_default();
            let tabs: Vec<Value> = tabs
                .into_iter()
                .map(|(url, title, agent)| json!({ "url": url.map(|u| u.to_string()), "title": title.map(|t| t.to_string()), "agent": agent }))
                .collect();
            Ok(json!({ "tabs": tabs }))
        });
    }
    // The agent's tab, made and shown if needed.
    let tab = window
        .update(cx, |_, window, cx| thread.update(cx, |thread, cx| thread.agent_tab(window, cx)))
        .map_err(|_| "The Orbit window closed.".to_owned())?
        .ok_or("Every preview tab is taken: close one for the agent.")?;
    match tool.as_str() {
        "open" => {
            let text = args["url"].as_str().ok_or("Give an address.")?.to_owned();
            window
                .update(cx, |_, window, cx| tab.update(cx, |tab, cx| tab.open_address(&text, window, cx).map(|_| ())))
                .map_err(|_| "The Orbit window closed.".to_owned())?
                .map_err(|e| e.to_string())?;
            wait_loaded(&tab, cx).await;
            Ok(page_info(&tab, cx))
        }
        "snapshot" => {
            let session = session(&tab, cx).await?;
            let shot = session.call("Page.captureScreenshot", json!({ "format": "png" })).await.map_err(|e| e.to_string())?;
            let page = evaluate(&session, SNAPSHOT_SCRIPT).await?;
            let mut out = page;
            out["image"] = shot["data"].clone();
            Ok(out)
        }
        "click" => {
            let session = session(&tab, cx).await?;
            let (x, y) = match args["selector"].as_str() {
                Some(selector) => {
                    let found = evaluate(&session, &center_script(selector)).await?;
                    match (found["x"].as_f64(), found["y"].as_f64()) {
                        (Some(x), Some(y)) => (x, y),
                        _ => return Err(format!("Nothing on the page matches “{selector}”.")),
                    }
                }
                None => (
                    args["x"].as_f64().ok_or("Give a selector, or x and y.")?,
                    args["y"].as_f64().ok_or("Give a selector, or x and y.")?,
                ),
            };
            let _ = cx.update(|cx| tab.update(cx, |tab, cx| tab.show_agent_pointer(x as f32, y as f32, cx)));
            for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
                session
                    .call("Input.dispatchMouseEvent", json!({ "type": kind, "x": x, "y": y, "button": "left", "buttons": u8::from(kind == "mousePressed"), "clickCount": 1 }))
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(json!({ "clicked": { "x": x, "y": y } }))
        }
        "type" => {
            let session = session(&tab, cx).await?;
            if let Some(selector) = args["selector"].as_str() {
                let found = evaluate(&session, &focus_script(selector)).await?;
                if found != json!(true) {
                    return Err(format!("Nothing on the page matches “{selector}”."));
                }
            }
            let text = args["text"].as_str().ok_or("Give the text to type.")?;
            session.call("Input.insertText", json!({ "text": text })).await.map_err(|e| e.to_string())?;
            Ok(json!({ "typed": text.chars().count() }))
        }
        "press" => {
            let session = session(&tab, cx).await?;
            let key = args["key"].as_str().ok_or("Name a key.")?;
            let (name, code, vk) = key_codes(key).ok_or_else(|| format!("Orbit can’t press “{key}”."))?;
            for kind in ["keyDown", "keyUp"] {
                let text = if kind == "keyDown" && name == "Enter" { "\r" } else { "" };
                session
                    .call(
                        "Input.dispatchKeyEvent",
                        json!({ "type": kind, "key": name, "code": code, "windowsVirtualKeyCode": vk, "text": text }),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(json!({ "pressed": name }))
        }
        "eval" => {
            let session = session(&tab, cx).await?;
            let expression = args["expression"].as_str().ok_or("Give an expression.")?;
            Ok(json!({ "value": evaluate(&session, expression).await? }))
        }
        other => Err(format!("Unknown browser command “{other}”.")),
    }
}

/// Waits until the tab's page has loaded (or a while has passed).
async fn wait_loaded(tab: &Entity<BrowserView>, cx: &mut AsyncApp) {
    let started = Instant::now();
    // The load starts a moment after the address is set.
    cx.background_executor().timer(Duration::from_millis(150)).await;
    while started.elapsed() < LOAD_TIMEOUT {
        let ready = cx.update(|cx| tab.read(cx).is_page_ready());
        if ready {
            return;
        }
        cx.background_executor().timer(Duration::from_millis(100)).await;
    }
}

fn page_info(tab: &Entity<BrowserView>, cx: &mut AsyncApp) -> Value {
    cx.update(|cx| {
        let tab = tab.read(cx);
        json!({ "url": tab.url().map(|u| u.to_string()), "title": tab.title().map(|t| t.to_string()) })
    })
}

/// The tab's DevTools session once its Chrome page is up.
async fn session(tab: &Entity<BrowserView>, cx: &mut AsyncApp) -> Result<DevToolsSession, String> {
    let started = Instant::now();
    loop {
        let (session, has_page, chrome) = cx.update(|cx| {
            let tab = tab.read(cx);
            (tab.devtools_session(), tab.url().is_some(), tab.captures())
        });
        if let Some(session) = session {
            return Ok(session);
        }
        if chrome == Some(false) {
            return Err("Looking at and clicking in the preview needs the Chrome engine (Settings › General › Preview).".into());
        }
        if !has_page {
            return Err("The agent’s tab has no page: open one first.".into());
        }
        if started.elapsed() > Duration::from_secs(10) {
            return Err("The preview’s page didn’t start.".into());
        }
        cx.background_executor().timer(Duration::from_millis(100)).await;
    }
}

/// Runs `expression` in the page; its value, or why it failed.
async fn evaluate(session: &DevToolsSession, expression: &str) -> Result<Value, String> {
    let reply = session
        .call("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }))
        .await
        .map_err(|e| e.to_string())?;
    if let Some(exception) = reply.get("exceptionDetails") {
        return Err(exception["exception"]["description"].as_str().unwrap_or("The script failed.").to_owned());
    }
    Ok(reply["result"]["value"].clone())
}

/// The page's title, address, visible text and the elements to act on.
const SNAPSHOT_SCRIPT: &str = r#"(() => {
  const css = (el) => {
    if (el.id) return '#' + CSS.escape(el.id);
    const parts = [];
    for (let e = el; e && e.nodeType === 1 && parts.length < 5; e = e.parentElement) {
      let part = e.localName;
      const same = e.parentElement ? [...e.parentElement.children].filter(c => c.localName === e.localName) : [];
      if (same.length > 1) part += ':nth-of-type(' + (same.indexOf(e) + 1) + ')';
      parts.unshift(part);
      if (e.id) { parts[0] = '#' + CSS.escape(e.id); break; }
    }
    return parts.join(' > ');
  };
  const elements = [];
  for (const el of document.querySelectorAll('a[href], button, input, textarea, select, [role=button], [role=link], [contenteditable=true]')) {
    const r = el.getBoundingClientRect();
    if (r.width < 1 || r.height < 1 || r.bottom < 0 || r.top > innerHeight) continue;
    const name = (el.getAttribute('aria-label') || el.innerText || el.value || el.placeholder || el.title || '').trim().slice(0, 80);
    elements.push({ selector: css(el), tag: el.localName, name, x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) });
    if (elements.length >= 60) break;
  }
  const text = (document.body ? document.body.innerText : '').slice(0, 8000);
  return { title: document.title, url: location.href, text, elements, viewport: { width: innerWidth, height: innerHeight } };
})()"#;

/// The center of the element `selector` names, scrolled into view.
fn center_script(selector: &str) -> String {
    let selector = serde_json::to_string(selector).unwrap_or_default();
    format!(
        "(() => {{ const el = document.querySelector({selector}); if (!el) return null; el.scrollIntoView({{ block: 'center', inline: 'center' }}); const r = el.getBoundingClientRect(); return {{ x: r.x + r.width / 2, y: r.y + r.height / 2 }}; }})()"
    )
}

/// Focuses the element `selector` names; `true` when there is one.
fn focus_script(selector: &str) -> String {
    let selector = serde_json::to_string(selector).unwrap_or_default();
    format!("(() => {{ const el = document.querySelector({selector}); if (!el) return false; el.focus(); return true; }})()")
}

/// A key's DevTools name, code and Windows virtual-key code.
fn key_codes(key: &str) -> Option<(&'static str, &'static str, u32)> {
    const KEYS: &[(&str, &str, u32)] = &[
        ("Enter", "Enter", 13),
        ("Tab", "Tab", 9),
        ("Escape", "Escape", 27),
        ("Backspace", "Backspace", 8),
        ("Delete", "Delete", 46),
        ("ArrowUp", "ArrowUp", 38),
        ("ArrowDown", "ArrowDown", 40),
        ("ArrowLeft", "ArrowLeft", 37),
        ("ArrowRight", "ArrowRight", 39),
        ("Home", "Home", 36),
        ("End", "End", 35),
        ("PageUp", "PageUp", 33),
        ("PageDown", "PageDown", 34),
    ];
    let wanted = match key.to_ascii_lowercase().as_str() {
        "return" => "enter".to_owned(),
        "esc" => "escape".to_owned(),
        "up" | "down" | "left" | "right" => format!("arrow{}", key.to_ascii_lowercase()),
        other => other.to_owned(),
    };
    KEYS.iter().find(|(name, _, _)| name.to_ascii_lowercase() == wanted).copied()
}

#[cfg(test)]
mod tests {
    use super::{center_script, focus_script, key_codes, serve};
    use futures::StreamExt as _;
    use serde_json::json;
    use std::io::{BufRead as _, BufReader, Write as _};

    /// Sends `line` to a connection `serve` answers; the request it passes
    /// on is answered with `{ "echo": tool }`.
    fn round_trip(line: &str) -> serde_json::Value {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<super::Request>();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            serve(stream, "secret", &tx);
        });
        std::thread::spawn(move || {
            if let Some((request, reply)) = futures::executor::block_on(rx.next()) {
                let _ = reply.send(json!({ "ok": true, "result": { "echo": request["tool"] } }));
            }
        });
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        writeln!(stream, "{line}").unwrap();
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer).unwrap();
        serde_json::from_str(answer.trim()).unwrap()
    }

    #[test]
    fn requests_need_the_token_and_are_answered_on_their_line() {
        let refused = round_trip(&json!({ "token": "guess", "tool": "eval" }).to_string());
        assert_eq!(refused, json!({ "ok": false, "error": "Not allowed." }));
        // What the CLI sends (orbit_cli::browser::request).
        let request = json!({ "token": "secret", "tool": "open", "thread": null, "args": { "url": "3000" } });
        assert_eq!(round_trip(&request.to_string()), json!({ "ok": true, "result": { "echo": "open" } }));
    }

    #[test]
    fn keys_and_selectors_are_read_safely() {
        assert_eq!(key_codes("enter"), Some(("Enter", "Enter", 13)));
        assert_eq!(key_codes("Esc"), Some(("Escape", "Escape", 27)));
        assert_eq!(key_codes("up"), Some(("ArrowUp", "ArrowUp", 38)));
        assert_eq!(key_codes("F13"), None);
        // A selector can't break out of its string.
        assert!(center_script("a\"); alert(1); (\"").contains(r#"document.querySelector("a\"); alert(1); (\"")"#));
        assert!(focus_script("#q").contains(r##"document.querySelector("#q")"##));
    }
}
