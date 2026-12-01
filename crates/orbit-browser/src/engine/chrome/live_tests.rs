//! The engine against a real Chrome: launched headless over the pipe, a page
//! from a local test server, a frame, a click that changes the page, and a
//! picked element. Skipped (not failed) when no Chromium browser is installed.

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
</body></html>"#;

/// Serves [`PAGE`] on a loopback port until the process ends.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            // Read the request head and answer with the page.
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                PAGE.len()
            );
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
    let target = block_on(Target::open(browser.clone(), (400, 300), events_tx, wake_tx)).expect("a page opens");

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

    // A frame arrives, at twice the CSS size (the device scale).
    let started = Instant::now();
    block_on(wake.next()).expect("woken for a frame");
    let mut frame = None;
    // A frame laid out before the size applied may come first.
    eventually("a decoded frame of the page's size", || {
        frame = target.frames().take().filter(|f| f.metadata.css_width == 400.);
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

    drop(target);
    browser.kill();
    let _ = std::fs::remove_dir_all(profile);
}
