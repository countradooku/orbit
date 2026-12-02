//! The engine against a real Chrome: launched headless over the pipe, a page
//! from a local test server, a frame, a click that changes the page, a
//! picked element, a new device scale, a middle-click's page and a download
//! that doesn't replace a file of the same name. Skipped (not failed) when no Chromium browser
//! is installed.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc;
use futures::executor::block_on;
use serde_json::json;

use super::discover::{Search, find};
use super::process::Browser;
use super::target::Target;

const PAGE: &str = r#"<!doctype html>
<html><head><title>Orbit live test</title>
<style>body { margin: 0; font: 16px sans-serif; } #go { position: absolute; left: 40px; top: 40px; width: 120px; height: 40px; }</style>
</head><body>
<button id="go" class="primary big" onclick="document.getElementById('out').textContent = 'clicked ' + event.detail">Go</button>
<p id="out" style="position:absolute; top: 120px; left: 40px">waiting</p>
<input id="field" style="position:absolute; top: 180px; left: 40px">
<a id="away" href="/elsewhere" style="position:absolute; top: 220px; left: 40px; font-size: 20px">Elsewhere</a>
</body></html>"#;

/// What `/file.txt` answers: a download.
const FILE: &str = "saved by the preview\n";

/// Serves [`PAGE`] on a loopback port until the process ends.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            // Read the request head and answer with the page, or the file.
            let _ = reader.read_line(&mut line);
            let file = line.starts_with("GET /file.txt");
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let _ = if file {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=\"notes.txt\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{FILE}",
                    FILE.len()
                )
            } else {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                    PAGE.len()
                )
            };
        }
    });
    port
}

/// Waits until `check` holds, up to a few seconds.
fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn a_real_chrome_loads_draws_and_takes_a_click() {
    let Some(program) = find(&Search::from_env()) else {
        eprintln!("skipped: no Chromium browser is installed");
        return;
    };
    let profile = std::env::temp_dir().join(format!("orbit-chrome-live-{}", std::process::id()));
    let browser = Browser::launch(&program, &profile, 2.).expect("Chrome starts");
    let (events_tx, mut events) = mpsc::unbounded();
    let (wake_tx, mut wake) = mpsc::unbounded();
    let target = block_on(Target::open(browser.clone(), (400, 300), 2., events_tx, wake_tx)).expect("a page opens");
    assert!(browser.is_own(target.id()));

    let port = serve();
    let error = block_on(target.navigate(&format!("http://127.0.0.1:{port}/"))).expect("navigates");
    assert_eq!(error, None);
    // The load finishes.
    block_on(async {
        while let Some(event) = events.next().await {
            if event.method == "Page.loadEventFired" {
                break;
            }
        }
    });

    // A frame arrives, at twice the CSS size (the device scale of the screen
    // the page's window is on).
    let started = Instant::now();
    block_on(wake.next()).expect("woken for a frame");
    let mut frame = None;
    // A frame laid out before the size applied may come first.
    eventually("a decoded frame of the page's size", || {
        frame = target.frames().take().filter(|f| f.metadata.css_width == 400. && f.metadata.fits(f.width, f.height));
        frame.is_some()
    });
    let frame = frame.unwrap();
    eprintln!("first frame {}×{} after {:?}", frame.width, frame.height, started.elapsed());
    assert_eq!((frame.width, frame.height), (800, 600));
    assert_eq!(frame.bgra.len(), 800 * 600 * 4);
    assert_eq!((frame.metadata.css_width, frame.metadata.css_height), (400., 300.));

    // Scrolling: the wheel to the first frame that shows it, and keeping up
    // with a burst of wheel events.
    block_on(target.evaluate("document.body.style.height = '5000px'")).unwrap();
    while target.frames().take().is_some() {}
    let mut latencies = Vec::new();
    for step in 1..=20 {
        let wheel = Instant::now();
        target.notify(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseWheel", "x": 200, "y": 150, "deltaX": 0, "deltaY": 40 }),
        );
        let mut shown = None;
        eventually("a scrolled frame", || {
            if let Some(frame) = target.frames().take()
                && frame.metadata.scroll_y >= (step * 40) as f32
            {
                shown = Some((frame.received.duration_since(wheel), frame.decoded.duration_since(frame.received)));
            }
            shown.is_some()
        });
        latencies.push(shown.unwrap());
    }
    let mut arrived: Vec<_> = latencies.iter().map(|(a, _)| *a).collect();
    let mut decoding: Vec<_> = latencies.iter().map(|(_, d)| *d).collect();
    arrived.sort();
    decoding.sort();
    eprintln!(
        "wheel to frame received: median {:?}, worst {:?}; decoding: median {:?} (device scale 2, 800×600 pixels)",
        arrived[arrived.len() / 2],
        arrived.last().unwrap(),
        decoding[decoding.len() / 2],
    );
    block_on(target.evaluate("scrollTo(0, 0); document.body.style.height = ''")).unwrap();

    // A click at the button's centre reaches it, with its click count.
    for kind in ["mousePressed", "mouseReleased"] {
        target.notify(
            "Input.dispatchMouseEvent",
            json!({ "type": kind, "x": 100, "y": 60, "button": "left", "buttons": 1, "clickCount": 1 }),
        );
    }
    eventually("the click to change the page", || {
        block_on(target.evaluate("document.getElementById('out').textContent")).ok() == Some(json!("clicked 1"))
    });

    // Typing reaches a focused field through key events and text input.
    block_on(target.evaluate("document.getElementById('field').focus()")).unwrap();
    let keystroke = gpui_kit::Keystroke::parse("a").unwrap();
    let mut keystroke = keystroke;
    keystroke.key_char = Some("a".into());
    target.notify("Input.dispatchKeyEvent", super::keys::key_down(&keystroke, false).unwrap());
    target.notify("Input.dispatchKeyEvent", super::keys::key_up(&keystroke).unwrap());
    target.notify("Input.insertText", json!({ "text": "é" }));
    eventually("the typed text", || {
        block_on(target.evaluate("document.getElementById('field').value")).ok() == Some(json!("aé"))
    });

    // Inspect mode: a click picks the element under the pointer instead of
    // reaching the page.
    block_on(target.call("DOM.enable", json!({}))).unwrap();
    block_on(target.call("Overlay.enable", json!({}))).unwrap();
    block_on(target.call(
        "Overlay.setInspectMode",
        json!({ "mode": "searchForNode", "highlightConfig": super::capture::HIGHLIGHT.clone() }),
    ))
    .unwrap();
    for (kind, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 1)] {
        let button = if kind == "mouseMoved" { "none" } else { "left" };
        target.notify(
            "Input.dispatchMouseEvent",
            json!({ "type": kind, "x": 100, "y": 60, "button": button, "buttons": buttons, "clickCount": 1 }),
        );
    }
    let requested = block_on(async {
        while let Some(event) = events.next().await {
            if event.method == "Overlay.inspectNodeRequested" {
                return event.params["backendNodeId"].clone();
            }
        }
        serde_json::Value::Null
    });
    let picked = block_on(super::capture::element(&target.handle(), requested)).expect("the picked element");
    assert_eq!(picked.selector(), "#go", "the click picked the button");
    eprintln!("picked {}", picked.selector());
    assert_eq!(
        block_on(target.evaluate("document.getElementById('out').textContent")).unwrap(),
        json!("clicked 1"),
        "the picking click didn't reach the page"
    );
    target.send("Overlay.setInspectMode", json!({ "mode": "none", "highlightConfig": {} }));

    // Picking the button gives a selector, its markup and a crop at device scale.
    let node = block_on(target.call("DOM.getDocument", json!({}))).and_then(|doc| {
        block_on(target.call("DOM.querySelector", json!({ "nodeId": doc["root"]["nodeId"], "selector": "#go" })))
    });
    let node_id = node.expect("the button")["nodeId"].clone();
    let described = block_on(target.call("DOM.describeNode", json!({ "nodeId": node_id }))).unwrap();
    let picked = block_on(super::capture::element(&target.handle(), described["node"]["backendNodeId"].clone()))
        .expect("the element is described");
    assert_eq!(picked.selector(), "#go");
    assert_eq!(picked.tag(), "button");
    assert!(picked.html().starts_with("<button id=\"go\""), "{}", picked.html());
    let crop = picked.crop().expect("a crop");
    assert_eq!(super::capture::png_size(crop), Some((240, 80)));

    // A region: CSS pixels in, device pixels out.
    let region = gpui_kit::Bounds { origin: gpui_kit::point(10., 10.), size: gpui_kit::size(50., 20.) };
    let shot = block_on(super::capture::screenshot(&target.handle(), Some(region))).unwrap();
    assert_eq!(shot.size(), (100, 40));

    // The window moved to a screen with another scale: the page follows it
    // without restarting anything.
    target.place((400, 300), 1.5);
    block_on(target.resize((400, 300), 1.5)).unwrap();
    let mut frame = None;
    let mut n = 0;
    eventually("a frame at the new scale", || {
        // A page that doesn't change sends no frames: keep changing it.
        n += 1;
        block_on(target.evaluate(&format!("document.getElementById('out').textContent = 'scaled {n}'"))).unwrap();
        frame = target.frames().take().filter(|f| f.width == 600);
        frame.is_some()
    });
    let frame = frame.unwrap();
    assert_eq!((frame.width, frame.height, frame.metadata.css_width), (600, 450, 400.));
    let shot = block_on(super::capture::screenshot(&target.handle(), Some(region))).unwrap();
    assert_eq!(shot.size(), (75, 30), "captures follow the scale too");

    // A middle-click opens a page no preview made, with no opener and no
    // `Page.windowOpen`: what the engine closes and routes itself.
    let (seen_tx, seen) = std::sync::mpsc::channel();
    let _subscription = browser.connection().subscribe_browser(move |event| {
        if event.method == "Target.targetCreated" {
            let _ = seen_tx.send(event.params["targetInfo"].clone());
        }
    });
    block_on(browser.connection().call(None, "Target.setDiscoverTargets", json!({ "discover": true }))).unwrap();
    for kind in ["mousePressed", "mouseReleased"] {
        target.notify(
            "Input.dispatchMouseEvent",
            json!({ "type": kind, "x": 60, "y": 232, "button": "middle", "buttons": if kind == "mousePressed" { 4 } else { 0 }, "clickCount": 1 }),
        );
    }
    let stray = loop {
        let info = seen.recv_timeout(Duration::from_secs(15)).expect("a page for the middle-click");
        if info["type"] == "page" && info["targetId"] != target.id() && !browser.is_own(info["targetId"].as_str().unwrap()) {
            break info;
        }
    };
    eprintln!("middle-click page: {stray}");
    assert_ne!(stray["openerId"].as_str(), Some(target.id()), "not a popup of the preview: nothing else would close it");
    let stray_id = stray["targetId"].as_str().unwrap().to_owned();
    eventually("the middle-click page's address", || {
        block_on(browser.connection().call(None, "Target.getTargetInfo", json!({ "targetId": stray_id })))
            .is_ok_and(|i| i["targetInfo"]["url"].as_str().is_some_and(|u| u.ends_with("/elsewhere")))
    });
    block_on(browser.connection().call(None, "Target.closeTarget", json!({ "targetId": stray_id }))).unwrap();

    // A download of a file the Downloads folder has already: staged under
    // its id, then saved under a name of its own.
    let downloads = profile.join("downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::write(downloads.join("notes.txt"), "already here").unwrap();
    block_on(browser.connection().call(
        None,
        "Browser.setDownloadBehavior",
        json!({ "behavior": "allowAndName", "downloadPath": browser.staging_dir(), "eventsEnabled": true }),
    ))
    .unwrap();
    let (done_tx, done) = std::sync::mpsc::channel();
    let _downloads = browser.connection().subscribe_browser(move |event| {
        if event.method == "Browser.downloadProgress" && event.params["state"] == "completed" {
            let _ = done_tx.send(event.params.clone());
        }
    });
    block_on(target.evaluate(&format!("location.href = 'http://127.0.0.1:{port}/file.txt'"))).unwrap();
    let completed = done.recv_timeout(Duration::from_secs(15)).expect("the download completes");
    let staged = browser.staging_dir().join(completed["guid"].as_str().unwrap());
    let path = super::downloads::deliver(&staged, &downloads, "notes.txt").unwrap();
    eprintln!("{}", super::downloads::notice(&path, &downloads, "notes.txt"));
    assert_eq!(path, downloads.join("notes (1).txt"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), FILE);
    assert_eq!(std::fs::read_to_string(downloads.join("notes.txt")).unwrap(), "already here", "never written over");

    drop(target);
    browser.kill();
    // Chrome's helpers may still write to the profile for a moment.
    eventually("the profile removed", || {
        let _ = std::fs::remove_dir_all(&profile);
        !profile.exists()
    });
}

#[test]
fn a_real_chrome_finds_text_and_emulates_a_phone_in_dark_mode() {
    let Some(program) = find(&Search::from_env()) else {
        eprintln!("skipped: no Chromium browser is installed");
        return;
    };
    let profile = std::env::temp_dir().join(format!("orbit-chrome-options-{}", std::process::id()));
    let browser = Browser::launch(&program, &profile, 1.).expect("Chrome starts");
    let (events_tx, _events) = mpsc::unbounded();
    let (wake_tx, _wake) = mpsc::unbounded();
    let target = block_on(Target::open(browser, (400, 300), 1., events_tx, wake_tx)).expect("a page opens");
    let page = "data:text/html,<p>apple pie</p><p>Apple tart</p><p>pear</p>";
    assert_eq!(block_on(target.navigate(page)).expect("navigates"), None);
    eventually("the page's text", || {
        block_on(target.evaluate("document.body && document.body.innerText.includes('pear')")).ok() == Some(json!(true))
    });

    // Find: counted case-insensitively, stepping forward and back with wrap.
    let find = |query: &str, forward: bool| {
        super::super::find_result(&block_on(target.evaluate(&super::super::find_script(query, forward))).unwrap())
    };
    use super::super::EngineEvent::Found;
    assert_eq!(find("apple", true), Found { matches: 2, active: 1 });
    assert_eq!(find("apple", true), Found { matches: 2, active: 2 });
    assert_eq!(find("apple", true), Found { matches: 2, active: 1 }, "wraps");
    assert_eq!(find("apple", false), Found { matches: 2, active: 2 }, "back wraps");
    assert_eq!(find("plum", true), Found { matches: 0, active: 0 });
    assert_eq!(block_on(target.evaluate("getSelection().toString()")).unwrap(), json!(""));
    assert_eq!(find("pear", true), Found { matches: 1, active: 1 });
    assert_eq!(block_on(target.evaluate("getSelection().toString()")).unwrap(), json!("pear"));

    // A phone in dark mode: its width, mobile layout and colour scheme.
    target.set_metrics((375, 667), 1., true);
    block_on(target.call(
        "Emulation.setEmulatedMedia",
        json!({ "features": [{ "name": "prefers-color-scheme", "value": "dark" }] }),
    ))
    .unwrap();
    // Without a viewport tag a mobile browser lays out at 980 px; the screen is the phone's.
    eventually("the phone's screen", || block_on(target.evaluate("screen.width")).ok() == Some(json!(375)));
    assert_eq!(block_on(target.evaluate("matchMedia('(prefers-color-scheme: dark)').matches")).unwrap(), json!(true));
}

#[test]
fn developer_tools_open_as_a_page_and_profile_data_clears() {
    let Some(program) = find(&Search::from_env()) else {
        eprintln!("skipped: no Chromium browser is installed");
        return;
    };
    let profile = std::env::temp_dir().join(format!("orbit-chrome-devtools-{}", std::process::id()));
    let browser = Browser::launch(&program, &profile, 1.).expect("Chrome starts");
    let (events_tx, _events) = mpsc::unbounded();
    let (wake_tx, _wake) = mpsc::unbounded();
    let target = block_on(Target::open(browser.clone(), (400, 300), 1., events_tx, wake_tx)).expect("a page opens");
    let port = serve();
    block_on(target.navigate(&format!("http://127.0.0.1:{port}/"))).expect("navigates");

    // A cookie, then Clear cookies: gone.
    eventually("the cookie", || {
        let _ = block_on(target.evaluate("document.cookie = 'kept=1; max-age=3600'"));
        block_on(target.evaluate("document.cookie")).ok() == Some(json!("kept=1"))
    });
    block_on(target.call("Network.clearBrowserCookies", json!({}))).expect("cookies clear");
    block_on(target.call("Network.clearBrowserCache", json!({}))).expect("the cache clears");
    assert_eq!(block_on(target.evaluate("document.cookie")).unwrap(), json!(""));
    block_on(target.call("Page.reload", json!({ "ignoreCache": true }))).expect("a hard reload");

    // The developer tools: a page of their own that a preview can show.
    browser.creating();
    let reply = block_on(browser.connection().call(None, "Target.openDevTools", json!({ "targetId": target.id() })))
        .expect("developer tools open");
    let id = reply["targetId"].as_str().expect("their page").to_owned();
    browser.adopt(&id);
    let (tools_tx, _tools_events) = mpsc::unbounded();
    let (tools_wake, mut tools_woken) = mpsc::unbounded();
    let tools = block_on(Target::attach(browser.clone(), id.clone(), (600, 400), 1., tools_tx, tools_wake))
        .expect("their page attaches");
    assert_eq!(tools.id(), id);
    block_on(tools_woken.next()).expect("a frame of the developer tools");
    eventually("the developer tools' address", || {
        block_on(tools.evaluate("location.protocol")).ok() == Some(json!("devtools:"))
    });
}

#[test]
fn pages_report_their_icon_and_are_muted() {
    let Some(program) = find(&Search::from_env()) else {
        eprintln!("skipped: no Chromium browser is installed");
        return;
    };
    let profile = std::env::temp_dir().join(format!("orbit-chrome-icon-{}", std::process::id()));
    let browser = Browser::launch(&program, &profile, 1.).expect("Chrome starts");
    let (events_tx, mut events) = mpsc::unbounded();
    let (wake_tx, _wake) = mpsc::unbounded();
    let target = block_on(Target::open(browser.clone(), (400, 300), 1., events_tx, wake_tx)).expect("a page opens");
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
    let page = format!("<link rel=icon href=\"{png}\"><video id=v></video>");
    let url: String = format!("data:text/html,{}", url::form_urlencoded::byte_serialize(page.as_bytes()).collect::<String>().replace('+', "%20"));
    block_on(target.navigate(&url)).expect("navigates");
    // The icon arrives through the page binding.
    let icon = block_on(async {
        while let Some(event) = events.next().await {
            if event.method == "Runtime.bindingCalled"
                && event.str("name") == crate::engine::PAGE_BINDING
                && let Some(crate::engine::EngineEvent::FaviconChanged(Some(icon))) =
                    crate::engine::page_message(event.str("payload"))
            {
                return Some(icon);
            }
        }
        None
    });
    assert_eq!(icon.as_deref().map(|b| &b[1..4]), Some(&b"PNG"[..]));
    // Muting reaches the page's media; unmuting gives them back.
    block_on(target.evaluate(&crate::engine::mute_script(true))).unwrap();
    assert_eq!(block_on(target.evaluate("document.getElementById('v').muted")).unwrap(), json!(true));
    block_on(target.evaluate(&crate::engine::mute_script(false))).unwrap();
    assert_eq!(block_on(target.evaluate("document.getElementById('v').muted")).unwrap(), json!(false));
}

#[test]
fn passkeys_made_in_a_page_are_kept_in_the_profile() {
    let Some(program) = find(&Search::from_env()) else {
        eprintln!("skipped: no Chromium browser is installed");
        return;
    };
    let profile = std::env::temp_dir().join(format!("orbit-chrome-passkey-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile);
    let browser = Browser::launch(&program, &profile, 1.).expect("Chrome starts");
    let (events_tx, _events) = mpsc::unbounded();
    let (wake_tx, _wake) = mpsc::unbounded();
    let target = block_on(Target::open(browser.clone(), (400, 300), 1., events_tx, wake_tx)).expect("a page opens");
    let port = serve();
    block_on(target.navigate(&format!("http://localhost:{port}/"))).expect("navigates");
    eventually("the page", || block_on(target.evaluate("location.hostname")).ok() == Some(json!("localhost")));
    let made = block_on(target.evaluate(
        "navigator.credentials.create({ publicKey: { rp: { id: 'localhost', name: 'Orbit test' }, \
         user: { id: new Uint8Array([1, 2, 3]), name: 'ada', displayName: 'Ada' }, \
         challenge: new Uint8Array(16), pubKeyCredParams: [{ type: 'public-key', alg: -7 }], \
         authenticatorSelection: { residentKey: 'required', userVerification: 'required' } } }).then(c => c.type)",
    ));
    assert_eq!(made.unwrap(), json!("public-key"));
    let kept = super::passkeys::file(&profile);
    eventually("the passkey kept in the profile", || super::passkeys::read(&kept).len() == 1);
    assert_eq!(super::passkeys::read(&kept)[0]["rpId"], "localhost");
}
