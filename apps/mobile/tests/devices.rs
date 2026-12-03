//! The Devices page headless against a real host in process, whose
//! Android emulator is a fake `adb` (found through `ANDROID_HOME`, set
//! before anything else runs in this binary): listed under More, its
//! screen drawn, and a tap, Back, Home, typed text and a link sent from the
//! phone reach `adb` on the computer. Unix only (the fake is a shell
//! script).
#![cfg(unix)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use orbit_core::{EngineHandle, EngineOptions};
use orbit_net::host::HostControl;
use orbit_net::share::Share;
use orbit_proto::ShareCommand;

const WAIT: Duration = Duration::from_secs(20);

/// A real PNG: 2 × 4 pixels, one colour.
fn png() -> Vec<u8> {
    let mut out = Vec::new();
    let chunk = |out: &mut Vec<u8>, kind: &[u8], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        out.extend(crc32(&out[start..]).to_be_bytes());
    };
    out.extend(b"\x89PNG\r\n\x1a\n");
    chunk(&mut out, b"IHDR", &[0, 0, 0, 2, 0, 0, 0, 4, 8, 0, 0, 0, 0]);
    // Four rows of filter 0 and two grey pixels, stored uncompressed.
    let raw = [0u8, 128, 128].repeat(4);
    let mut zlib = vec![0x78, 0x01, 1, raw.len() as u8, 0, !(raw.len() as u8), 0xFF];
    zlib.extend(&raw);
    zlib.extend(adler32(&raw).to_be_bytes());
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for b in bytes {
        crc ^= u32::from(*b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for x in bytes {
        a = (a + u32::from(*x)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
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

fn wait(app: &mut Headless, text: &str) {
    app.wait_for_within(text, WAIT).unwrap_or_else(|e| panic!("{e}"));
}

fn wait_for_call(root: &std::path::Path, call: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let calls = std::fs::read_to_string(root.join("calls")).unwrap_or_default();
        if calls.lines().any(|l| l.contains(call)) {
            return;
        }
        assert!(Instant::now() < deadline, "adb never got `{call}`; it got:\n{calls}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_phone_streams_and_drives_the_computers_emulator() {
    let sdk = tempfile::tempdir().unwrap();
    fake_sdk(sdk.path());
    // SAFETY: the only test in this binary, before any other thread starts.
    unsafe { std::env::set_var("ANDROID_HOME", sdk.path()) };

    // The host, sharing itself on an ephemeral port.
    let dir = tempfile::tempdir().unwrap();
    let engine = EngineHandle::start(EngineOptions { data_dir: dir.path().to_owned(), probe_providers: false }).unwrap();
    let share = Share::start(engine, Arc::new(HostControl::default()), dir.path());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let status = share.command(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") }).unwrap();
    let code = share.command(ShareCommand::NewCode).unwrap().code.unwrap().code;
    let link = orbit_net::share::pair_link(&format!("ws://127.0.0.1:{port}/"), &code, &status.key);

    // The phone pairs.
    let data = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::new(Root::of::<orbit_mobile_app::App>());
    config.data_dir = Some(data.path().to_owned());
    config.environment.os = nsh_core::platform::Os::Linux;
    let mut app = Headless::start(config).unwrap();
    wait(&mut app, "Pair with a computer");
    app.type_text("id:pair-address", &link).unwrap();
    app.press("Pair").unwrap();
    let deadline = Instant::now() + WAIT;
    let request = loop {
        if let Some(request) = share.status().pending.first().cloned() {
            break request;
        }
        assert!(Instant::now() < deadline, "no pairing request");
        std::thread::sleep(Duration::from_millis(20));
    };
    share.command(ShareCommand::Confirm { request: request.id, accept: true }).unwrap();
    wait(&mut app, "Inbox");

    // More, Devices: the emulator, then its screen.
    app.press("More").unwrap();
    app.press("Devices").unwrap();
    wait(&mut app, "Pixel 9");
    app.press("label:Pixel 9").unwrap();
    wait(&mut app, "Link to open");
    app.wait_for_gone("Reading the screen…", WAIT).unwrap_or_else(|e| panic!("{e}"));

    // A tap on the drawn screen is a tap on the device.
    app.press("id:device-screen").unwrap();
    wait_for_call(sdk.path(), "shell input tap");
    app.press("label:Device back").unwrap();
    wait_for_call(sdk.path(), "shell input keyevent 4");
    app.press("label:Device home").unwrap();
    wait_for_call(sdk.path(), "shell input keyevent 3");
    app.type_text("label:Text to type", "hello").unwrap();
    app.press("Type").unwrap();
    wait_for_call(sdk.path(), "shell input text hello");
    app.type_text("label:Link to open", "localhost:3000").unwrap();
    app.press("Open").unwrap();
    wait_for_call(sdk.path(), "-d https://localhost:3000");
}
