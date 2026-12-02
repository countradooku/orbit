//! The iOS Simulators and Android devices on the host's computer, for
//! [`HostCommand::Devices`](orbit_proto::HostCommand::Devices): which are
//! running, their screens, and input.
//!
//! * **iOS Simulator** (macOS): `xcrun simctl list devices booted`,
//!   `simctl io screenshot`, `simctl openurl`. simctl has no taps, keys or
//!   typing; when Meta's `idb` is installed, taps (`idb ui tap`, in points:
//!   the screenshot's pixels over the screen's density from `idb describe`),
//!   typed text and Home go through it. Without `idb` there is no input
//!   injection that needs no permission: the alternatives post events to the
//!   Simulator app's window, which needs the Accessibility permission and
//!   the window on screen, or build a UI test runner into the device.
//! * **Android** (any system with the SDK's `adb`): `adb devices -l`,
//!   `adb exec-out screencap -p`, `adb shell input` and `am start`.
//!
//! Everything here runs short commands: call it off the engine's thread.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use orbit_proto::{DeviceInfo, DeviceInput, DeviceKind};

/// The booted simulators in `xcrun simctl list devices booted -j`.
pub fn parse_simulators(json: &str, taps: bool) -> Vec<DeviceInfo> {
    let Ok(value) = sonic_rs::from_str::<sonic_rs::Value>(json) else { return Vec::new() };
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
    let Some(runtimes) = value.get("devices").and_then(|d| d.as_object()) else { return Vec::new() };
    runtimes
        .iter()
        .flat_map(|(_, list)| list.as_array().into_iter().flat_map(|a| a.iter()))
        .filter(|d| d.get("state").and_then(|s| s.as_str()) == Some("Booted"))
        .filter_map(|d| {
            Some(DeviceInfo {
                kind: DeviceKind::IosSimulator,
                id: d.get("udid")?.as_str()?.to_owned(),
                name: d.get("name")?.as_str()?.to_owned(),
                taps,
            })
        })
        .collect()
}

/// The ready devices in `adb devices -l`.
pub fn parse_adb(text: &str) -> Vec<DeviceInfo> {
    text.lines()
        .skip_while(|l| !l.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let (serial, state) = (words.next()?, words.next()?);
            if state != "device" {
                return None;
            }
            let model = words.find_map(|w| w.strip_prefix("model:")).unwrap_or(serial).replace('_', " ");
            Some(DeviceInfo { kind: DeviceKind::Android, id: serial.to_owned(), name: model, taps: true })
        })
        .collect()
}

/// A simulator's UDID (`8-4-4-4-12` hexadecimal digits); anything else is
/// an Android serial.
pub fn kind_of(id: &str) -> DeviceKind {
    let groups: Vec<&str> = id.split('-').collect();
    let shape = groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12]);
    if shape && groups.iter().all(|g| g.chars().all(|c| c.is_ascii_hexdigit())) {
        DeviceKind::IosSimulator
    } else {
        DeviceKind::Android
    }
}

fn adb() -> String {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(home) = std::env::var_os(var) {
            let path = PathBuf::from(&home).join("platform-tools").join(if cfg!(windows) { "adb.exe" } else { "adb" });
            if path.exists() {
                return path.to_string_lossy().into_owned();
            }
        }
    }
    "adb".into()
}

/// `idb` on `PATH` (Meta's iOS Development Bridge), if installed.
fn idb() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join("idb")).find(|p| p.is_file())
}

fn output(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then_some(out.stdout)
}

/// The devices running now.
pub fn list() -> Vec<DeviceInfo> {
    let mut devices = Vec::new();
    if cfg!(target_os = "macos")
        && let Some(json) = output("xcrun", &["simctl", "list", "devices", "booted", "-j"])
    {
        devices.extend(parse_simulators(&String::from_utf8_lossy(&json), idb().is_some()));
    }
    if let Some(text) = output(&adb(), &["devices", "-l"]) {
        devices.extend(parse_adb(&String::from_utf8_lossy(&text)));
    }
    devices
}

/// The device's screen as a PNG, with its size in pixels.
pub fn screenshot(id: &str) -> Result<(Vec<u8>, u32, u32), String> {
    let png = match kind_of(id) {
        DeviceKind::IosSimulator => {
            // simctl writes to a file only.
            let file = std::env::temp_dir().join(format!("orbit-device-{id}.png"));
            output("xcrun", &["simctl", "io", id, "screenshot", "--type=png", &file.to_string_lossy()])
                .ok_or("The simulator's screen couldn't be read.")?;
            let png = std::fs::read(&file).ok();
            let _ = std::fs::remove_file(&file);
            png.unwrap_or_default()
        }
        DeviceKind::Android => output(&adb(), &["-s", id, "exec-out", "screencap", "-p"]).unwrap_or_default(),
    };
    let (width, height) = png_size(&png).ok_or("The device's screen couldn't be read.")?;
    Ok((png, width, height))
}

/// A PNG's size, from its header.
pub fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if !png.starts_with(b"\x89PNG") {
        return None;
    }
    let w = u32::from_be_bytes(png.get(16..20)?.try_into().ok()?);
    let h = u32::from_be_bytes(png.get(20..24)?.try_into().ok()?);
    Some((w, h))
}

/// The screen's density (pixels per point) in `idb describe --json`.
pub fn idb_density(json: &str) -> Option<f64> {
    use sonic_rs::JsonValueTrait as _;
    let value: sonic_rs::Value = sonic_rs::from_str(json).ok()?;
    value.get("screen_dimensions")?.get("density")?.as_f64().filter(|d| *d > 0.)
}

/// The command that does `input` on device `id`, or why it can't be done.
/// `idb` is the `idb` program when installed and `density` the
/// simulator's, for a tap.
pub fn input_command(
    id: &str,
    input: &DeviceInput,
    idb: Option<&str>,
    density: Option<f64>,
) -> Result<(String, Vec<String>), String> {
    let strings = |args: &[&str]| args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
    match kind_of(id) {
        DeviceKind::IosSimulator => {
            if let DeviceInput::OpenUrl(url) = input {
                return Ok(("xcrun".into(), strings(&["simctl", "openurl", id, url])));
            }
            let Some(idb) = idb else {
                return Err("A simulator takes taps and keys through idb (`brew install idb-companion` and `pip install fb-idb`); simctl has none.".into());
            };
            let mut args = strings(&["ui"]);
            match input {
                DeviceInput::Tap { x, y } => {
                    let density = density.ok_or("idb couldn't describe the simulator's screen.")?;
                    let (x, y) = (f64::from(*x) / density, f64::from(*y) / density);
                    args.extend(strings(&["tap", "--udid", id, &format!("{x:.0}"), &format!("{y:.0}")]));
                }
                DeviceInput::Text(text) => args.extend(strings(&["text", "--udid", id, text])),
                DeviceInput::Home => args.extend(strings(&["button", "--udid", id, "HOME"])),
                DeviceInput::Back => return Err("An iPhone has no Back button.".into()),
                DeviceInput::OpenUrl(_) => unreachable!(),
            }
            Ok((idb.to_owned(), args))
        }
        DeviceKind::Android => {
            let mut args = strings(&["-s", id]);
            match input {
                DeviceInput::Tap { x, y } => {
                    args.extend(strings(&["shell", "input", "tap", &x.to_string(), &y.to_string()]));
                }
                // `input text` takes %s for spaces.
                DeviceInput::Text(text) => args.extend(strings(&["shell", "input", "text", &text.replace(' ', "%s")])),
                DeviceInput::Home => args.extend(strings(&["shell", "input", "keyevent", "3"])),
                DeviceInput::Back => args.extend(strings(&["shell", "input", "keyevent", "4"])),
                DeviceInput::OpenUrl(url) => {
                    args.extend(strings(&["shell", "am", "start", "-a", "android.intent.action.VIEW", "-d", url]));
                }
            }
            Ok((adb(), args))
        }
    }
}

/// Does `input` on device `id`.
pub fn send(id: &str, input: &DeviceInput) -> Result<(), String> {
    let idb = idb().map(|p| p.to_string_lossy().into_owned());
    let density = match (input, &idb) {
        (DeviceInput::Tap { .. }, Some(idb)) if kind_of(id) == DeviceKind::IosSimulator => {
            output(idb, &["describe", "--udid", id, "--json"]).and_then(|json| idb_density(&String::from_utf8_lossy(&json)))
        }
        _ => None,
    };
    let (program, args) = input_command(id, input, idb.as_deref(), density)?;
    let status = Command::new(&program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Couldn't run {program}: {e}"))?;
    status.success().then_some(()).ok_or_else(|| format!("{program} failed ({status})."))
}

#[cfg(test)]
mod tests {
    use super::*;

    const UDID: &str = "0A1B2C3D-0000-4E5F-8A9B-0123456789AB";

    #[test]
    fn devices_are_read_from_simctl_and_adb() {
        let simctl = format!(
            r#"{{"devices":{{"com.apple.CoreSimulator.SimRuntime.iOS-26-0":[{{"udid":"{UDID}","name":"iPhone 17","state":"Booted"}},{{"udid":"X","name":"Old","state":"Shutdown"}}]}}}}"#
        );
        assert_eq!(
            parse_simulators(&simctl, true),
            vec![DeviceInfo { kind: DeviceKind::IosSimulator, id: UDID.into(), name: "iPhone 17".into(), taps: true }]
        );
        let adb = "* daemon started *\nList of devices attached\nemulator-5554  device product:sdk model:Pixel_8 device:emu\nR58M  unauthorized usb:1\n\n";
        assert_eq!(
            parse_adb(adb),
            vec![DeviceInfo { kind: DeviceKind::Android, id: "emulator-5554".into(), name: "Pixel 8".into(), taps: true }]
        );
        assert_eq!(kind_of(UDID), DeviceKind::IosSimulator);
        assert_eq!(kind_of("emulator-5554"), DeviceKind::Android);
        assert_eq!(kind_of("R58M123"), DeviceKind::Android);
    }

    #[test]
    fn android_input_goes_through_adb() {
        let text = input_command("emulator-5554", &DeviceInput::Text("a b".into()), None, None).unwrap();
        assert_eq!(text.1.last().unwrap(), "a%sb");
        let tap = input_command("emulator-5554", &DeviceInput::Tap { x: 10, y: 20 }, None, None).unwrap();
        assert_eq!(tap.1[2..], ["shell", "input", "tap", "10", "20"]);
        let back = input_command("emulator-5554", &DeviceInput::Back, None, None).unwrap();
        assert_eq!(back.1[2..], ["shell", "input", "keyevent", "4"]);
    }

    #[test]
    fn simulators_tap_through_idb_in_points() {
        // Without idb: links only, and a reason for the rest.
        let link = input_command(UDID, &DeviceInput::OpenUrl("myapp://x".into()), None, None).unwrap();
        assert_eq!(link, ("xcrun".into(), vec!["simctl".into(), "openurl".into(), UDID.into(), "myapp://x".into()]));
        assert!(input_command(UDID, &DeviceInput::Tap { x: 1, y: 1 }, None, None).unwrap_err().contains("idb"));
        // With idb, a tap in screenshot pixels becomes points.
        let density = idb_density(r#"{"name":"iPhone 17","screen_dimensions":{"width":1179,"height":2556,"density":3.0,"width_points":393,"height_points":852}}"#);
        assert_eq!(density, Some(3.0));
        let (program, args) = input_command(UDID, &DeviceInput::Tap { x: 300, y: 600 }, Some("/opt/bin/idb"), density).unwrap();
        assert_eq!(program, "/opt/bin/idb");
        assert_eq!(args, ["ui", "tap", "--udid", UDID, "100", "200"]);
        let home = input_command(UDID, &DeviceInput::Home, Some("idb"), None).unwrap();
        assert_eq!(home.1, ["ui", "button", "--udid", UDID, "HOME"]);
        assert!(input_command(UDID, &DeviceInput::Back, Some("idb"), None).is_err());
        assert!(input_command(UDID, &DeviceInput::Tap { x: 1, y: 1 }, Some("idb"), None).is_err(), "no density, no tap");
    }

    #[test]
    fn png_sizes_come_from_the_header() {
        let png = [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), &640u32.to_be_bytes(), &480u32.to_be_bytes()].concat();
        assert_eq!(png_size(&png), Some((640, 480)));
        assert_eq!(png_size(b"GIF89a"), None);
    }
}
