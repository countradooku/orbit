//! The host's power state: whether the screen is locked, the computer runs
//! on battery, or the system is in low-power mode. Read on demand by the
//! engine's power monitor (`engine/agent_prefs.rs`) at the interval the
//! user set, never on a busy loop, and only while something is set to pause
//! on it.
//!
//! * **macOS**: `pmset -g batt` (power source), `pmset -g` (`lowpowermode`)
//!   and `ioreg -n Root -d1` (`CGSSessionScreenIsLocked`).
//! * **Linux**: `/sys/class/power_supply` (mains online), the platform or
//!   power-profiles-daemon profile (`low-power` / `power-saver`), and
//!   logind's `LockedHint` for the session.
//! * **Windows**: the battery's status from `Win32_Battery`; low power and
//!   the lock state are not read there (they stay `false`).
//!
//! Every reader is blocking: call [`read`] off the engine thread.

use std::process::Command;

use orbit_proto::PowerState;

/// Reads the power state now. Anything that can't be read counts as
/// "not paused" (`false`).
pub fn read() -> PowerState {
    #[cfg(target_os = "macos")]
    {
        PowerState {
            on_battery: output("pmset", &["-g", "batt"]).is_some_and(|o| mac_on_battery(&o)),
            low_power: output("pmset", &["-g"]).is_some_and(|o| mac_low_power(&o)),
            locked: output("ioreg", &["-n", "Root", "-d1"]).is_some_and(|o| mac_locked(&o)),
        }
    }
    #[cfg(target_os = "linux")]
    {
        let profile = std::fs::read_to_string("/sys/firmware/acpi/platform_profile")
            .ok()
            .or_else(|| output("powerprofilesctl", &["get"]))
            .unwrap_or_default();
        let session = std::env::var("XDG_SESSION_ID").unwrap_or_default();
        let locked = !session.is_empty()
            && output("loginctl", &["show-session", &session, "-p", "LockedHint"]).is_some_and(|o| linux_locked(&o));
        PowerState { on_battery: linux_on_battery(std::path::Path::new("/sys/class/power_supply")), low_power: linux_low_power(&profile), locked }
    }
    #[cfg(windows)]
    {
        let status = output("powershell", &["-NoProfile", "-NonInteractive", "-Command", "(Get-CimInstance Win32_Battery).BatteryStatus"]);
        PowerState { on_battery: status.is_some_and(|o| windows_on_battery(&o)), ..Default::default() }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        PowerState::default()
    }
}

#[allow(dead_code)]
fn output(program: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    command.args(args).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashes up.
        command.creation_flags(0x0800_0000);
    }
    let out = command.output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `pmset -g batt`: "Now drawing from 'Battery Power'".
#[allow(dead_code)]
fn mac_on_battery(out: &str) -> bool {
    out.lines().next().is_some_and(|l| l.contains("'Battery Power'"))
}

/// `pmset -g`: a ` lowpowermode   1` line (`powermode 1` on some models).
#[allow(dead_code)]
fn mac_low_power(out: &str) -> bool {
    out.lines().any(|l| {
        let mut words = l.split_whitespace();
        matches!((words.next(), words.next()), (Some("lowpowermode" | "powermode"), Some("1")))
    })
}

/// `ioreg -n Root -d1`: the console session's `"CGSSessionScreenIsLocked"=Yes`.
#[allow(dead_code)]
fn mac_locked(out: &str) -> bool {
    out.contains("\"CGSSessionScreenIsLocked\"=Yes")
}

/// Mains power supplies all offline while a battery is present.
#[allow(dead_code)]
fn linux_on_battery(dir: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    let (mut battery, mut mains_online) = (false, false);
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = std::fs::read_to_string(path.join("type")).unwrap_or_default();
        match kind.trim() {
            "Battery" => battery |= std::fs::read_to_string(path.join("present")).map(|p| p.trim() == "1").unwrap_or(true),
            "Mains" | "USB" => mains_online |= std::fs::read_to_string(path.join("online")).is_ok_and(|o| o.trim() == "1"),
            _ => {}
        }
    }
    battery && !mains_online
}

#[allow(dead_code)]
fn linux_low_power(profile: &str) -> bool {
    matches!(profile.trim(), "low-power" | "power-saver" | "quiet")
}

#[allow(dead_code)]
fn linux_locked(out: &str) -> bool {
    out.trim().eq_ignore_ascii_case("LockedHint=yes")
}

/// `Win32_Battery.BatteryStatus`: 1 is "discharging".
#[allow(dead_code)]
fn windows_on_battery(out: &str) -> bool {
    out.lines().any(|l| l.trim() == "1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_readings_are_parsed() {
        assert!(mac_on_battery("Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t83%; discharging;"));
        assert!(!mac_on_battery("Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged;"));
        assert!(mac_low_power("System-wide power settings:\nCurrently in use:\n lowpowermode         1\n sleep 1\n"));
        assert!(!mac_low_power(" lowpowermode         0\n"));
        assert!(mac_locked(r#"  | "IOConsoleUsers" = ({"kCGSSessionOnConsoleKey"=Yes,"CGSSessionScreenIsLocked"=Yes})"#));
        assert!(!mac_locked(r#"  | "IOConsoleUsers" = ({"kCGSSessionOnConsoleKey"=Yes})"#));
    }

    #[test]
    fn linux_readings_are_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let supply = |name: &str, files: &[(&str, &str)]| {
            let d = dir.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            for (f, v) in files {
                std::fs::write(d.join(f), v).unwrap();
            }
        };
        supply("BAT0", &[("type", "Battery\n"), ("present", "1\n")]);
        supply("AC", &[("type", "Mains\n"), ("online", "0\n")]);
        assert!(linux_on_battery(dir.path()));
        supply("AC", &[("type", "Mains\n"), ("online", "1\n")]);
        assert!(!linux_on_battery(dir.path()));
        assert!(linux_low_power("power-saver\n"));
        assert!(!linux_low_power("balanced"));
        assert!(linux_locked("LockedHint=yes\n"));
        assert!(windows_on_battery("1\r\n"));
        assert!(!windows_on_battery("2\r\n"));
    }
}
