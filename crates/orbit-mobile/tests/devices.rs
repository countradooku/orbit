//! The phone's Devices page against a real host in process: the host's
//! Android devices come from a fake `adb` (its SDK found through
//! `ANDROID_HOME`, set before anything else runs in this binary), listed,
//! their screen read and driven from the phone over the wire. Unix only
//! (the fake is a shell script).
#![cfg(unix)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use orbit_core::{EngineHandle, EngineOptions};
use orbit_mobile::*;

const WAIT: Duration = Duration::from_secs(15);

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

/// A PNG header saying 1080 × 2400.
fn png() -> Vec<u8> {
    [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), &1080u32.to_be_bytes(), &2400u32.to_be_bytes(), b"rest"].concat()
}

/// An SDK under `root` whose `adb` knows one emulator and notes each call
/// in `root/calls`.
fn fake_sdk(root: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let tools = root.join("platform-tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::write(root.join("screen.png"), png()).unwrap();
    let script = format!(
        r#"#!/bin/sh
root="{root}"
case "$*" in
  "devices -l") printf 'List of devices attached\nemulator-5554          device product:sdk model:Pixel_9 device:emu\n' ;;
  "-s emulator-5554 exec-out screencap -p") cat "$root/screen.png" ;;
  *"screencap -p") exit 1 ;;
  *) echo "$*" >> "$root/calls" ;;
esac
"#,
        root = root.display()
    );
    let adb = tools.join("adb");
    std::fs::write(&adb, script).unwrap();
    std::fs::set_permissions(&adb, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn host(engine: EngineHandle, token: &str) -> String {
    let token = token.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            orbit_net::server::serve_on(engine, listener, token).await.unwrap();
        })
    });
    format!("ws://{}/", rx.recv().unwrap())
}

#[test]
fn the_phone_lists_streams_and_drives_the_hosts_devices() {
    let sdk = tempfile::tempdir().unwrap();
    fake_sdk(sdk.path());
    // SAFETY: the only test in this binary, before any other thread starts.
    unsafe { std::env::set_var("ANDROID_HOME", sdk.path()) };

    let host_dir = tempfile::tempdir().unwrap();
    let phone_dir = tempfile::tempdir().unwrap();
    let engine = EngineHandle::start(EngineOptions { data_dir: host_dir.path().to_owned(), probe_providers: false }).unwrap();
    let address = host(engine, "secret");
    let core = Arc::new(OrbitCore::new(phone_dir.path().to_string_lossy().into_owned(), new_cache_key()).unwrap());
    let paired = core.add_host(address, "secret".into(), "Desk".into()).unwrap();
    core.connect(paired.id).unwrap();
    let deadline = Instant::now() + WAIT;
    while core.connection().phase != ConnectionPhase::Connected {
        assert!(Instant::now() < deadline, "never connected");
        std::thread::sleep(Duration::from_millis(20));
    }

    // The emulator is listed (a simulator booted on this Mac may be too).
    let devices = block_on(core.devices()).unwrap();
    let pixel = devices.iter().find(|d| d.id == "emulator-5554").unwrap_or_else(|| panic!("{devices:?}"));
    assert_eq!((pixel.name.as_str(), pixel.kind.as_str(), pixel.taps, pixel.back), ("Pixel 9", "Android", true, true));

    // Its screen, with its size from the PNG.
    let screen = block_on(core.device_screen("emulator-5554".into())).unwrap();
    assert_eq!((screen.width, screen.height, screen.png), (1080, 2400, png()));

    // A touch in the middle of the drawn screen taps its middle pixel; keys,
    // text and links go through.
    let (x, y) = tap_point(400.0, 600.0, screen.width, screen.height, 200.0, 300.0).unwrap();
    block_on(core.device_tap("emulator-5554".into(), x, y)).unwrap();
    block_on(core.device_type("emulator-5554".into(), "hi there".into())).unwrap();
    block_on(core.device_back("emulator-5554".into())).unwrap();
    block_on(core.device_home("emulator-5554".into())).unwrap();
    block_on(core.device_open("emulator-5554".into(), "example.com".into())).unwrap();
    assert!(block_on(core.device_open("emulator-5554".into(), " ".into())).is_err());
    let calls = std::fs::read_to_string(sdk.path().join("calls")).unwrap();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        [
            "-s emulator-5554 shell input tap 540 1200",
            "-s emulator-5554 shell input text hi%sthere",
            "-s emulator-5554 shell input keyevent 4",
            "-s emulator-5554 shell input keyevent 3",
            "-s emulator-5554 shell am start -a android.intent.action.VIEW -d https://example.com",
        ]
    );

    // A device that went away is said plainly.
    assert!(block_on(core.device_screen("emulator-9999".into())).is_err());
}
