//! Capturing the window in front, on each system, with the tools the
//! system has (no extra permissions beyond the system's own prompts):
//!
//! * **macOS**: the frontmost app's front window from the window server
//!   (JavaScript for Automation reads `CGWindowListCopyWindowInfo`), drawn
//!   by `screencapture -l` (Screen Recording permission). Its text, when
//!   asked, from the Accessibility tree through System Events
//!   (Accessibility permission).
//! * **Windows**: PowerShell: the foreground window's rectangle copied from
//!   the screen (per-monitor DPI aware), its title and process; its text
//!   from UI Automation.
//! * **Linux**: by desktop. Hyprland (`hyprctl activewindow` + `grim`),
//!   Sway (`swaymsg -t get_tree` + `grim`), niri (`niri msg focused-window`,
//!   then its screenshot action), GNOME (`gnome-screenshot -w`), KDE Plasma (`spectacle -a`)
//!   and X11 (`xdotool` + `import`). Each says what to install when its tool
//!   is missing. Its text, when asked, from the AT-SPI tree of the active
//!   window (Python's `gi` bindings to `libatspi`: `python3-gi` and the Atspi
//!   typelib, which GNOME usually has; without them the capture has no text).
//!
//! All of this is slow (a process or two): call it off the UI thread.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

/// A captured window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Captured {
    pub png: Vec<u8>,
    /// The app's name, as the system shows it.
    pub app: String,
    /// The window's title (may be empty).
    pub title: String,
    /// The window's text: its accessibility tree, indented, when asked for
    /// and readable.
    pub text: Option<String>,
}

/// The longest accessibility text kept.
pub const MAX_TEXT: usize = 20_000;

/// Captures the window in front into a PNG under `scratch` (a folder
/// Orbit owns), with its accessibility text when `accessibility` is set.
pub fn foreground(accessibility: bool, scratch: &Path) -> Result<Captured, String> {
    std::fs::create_dir_all(scratch).map_err(|e| format!("Couldn’t make a folder for the capture: {e}"))?;
    let file = scratch.join(format!("capture-{}.png", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let mut captured = if cfg!(target_os = "macos") {
        mac(&file, accessibility)?
    } else if cfg!(windows) {
        windows(&file, accessibility)?
    } else {
        let mut captured = linux(&file, &Desktop::detect())?;
        if accessibility {
            captured.text = run("python3", &["-c", LINUX_TEXT], Duration::from_secs(8)).ok().map(|out| atspi_text(&out));
        }
        captured
    };
    let png = std::fs::read(&file).map_err(|_| no_image_message())?;
    let _ = std::fs::remove_file(&file);
    if !png.starts_with(b"\x89PNG") {
        return Err(no_image_message());
    }
    captured.png = png;
    captured.text = captured.text.take().map(|t| clip(&t)).filter(|t| !t.trim().is_empty());
    Ok(captured)
}

fn no_image_message() -> String {
    if cfg!(target_os = "macos") {
        "The window couldn’t be captured. Allow Orbit in System Settings › Privacy & Security › Screen Recording, then try again.".into()
    } else {
        "The window couldn’t be captured.".into()
    }
}

/// `text` cut to [`MAX_TEXT`] on a line boundary, saying so.
pub fn clip(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_owned();
    }
    let cut = text[..MAX_TEXT].rfind('\n').unwrap_or_else(|| text.floor_char_boundary(MAX_TEXT));
    format!("{}\n… (cut at {} KB)", &text[..cut], MAX_TEXT / 1000)
}

/// Runs `program` with `args`, up to `limit`, and returns its standard output.
fn run(program: &str, args: &[&str], limit: Duration) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { format!("`{program}` isn’t installed.") } else { e.to_string() })?;
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > limit => {
                let _ = child.kill();
                return Err(format!("`{program}` took too long."));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if err.is_empty() { format!("`{program}` failed.") } else { err });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

// ── macOS ───────────────────────────────────────────────────────────────

/// The frontmost app's front window: `{ id, app, title, pid }`.
const MAC_WINDOW: &str = r#"ObjC.import('CoreGraphics'); ObjC.import('AppKit');
const pid = $.NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
const list = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly | $.kCGWindowListExcludeDesktopElements, $.kCGNullWindowID))) || [];
const w = list.find(w => w.kCGWindowOwnerPID === pid && w.kCGWindowLayer === 0) || list.find(w => w.kCGWindowLayer === 0);
JSON.stringify(w ? { id: w.kCGWindowNumber, app: w.kCGWindowOwnerName || '', title: w.kCGWindowName || '', pid: w.kCGWindowOwnerPID } : null)"#;

/// The front window's accessibility tree through System Events, `PID`
/// replaced: role, name and value per element, indented, at most 400.
const MAC_TEXT: &str = r#"const se = Application('System Events');
const p = se.processes.whose({ unixId: PID })[0];
const out = [];
function walk(el, depth) {
  if (out.length >= 400 || depth > 14) return;
  let role = '', name = '', value = '';
  try { role = el.role(); } catch (e) {}
  try { name = el.name() || el.description() || ''; } catch (e) {}
  try { const v = el.value(); if (typeof v === 'string') value = v; } catch (e) {}
  if (name || value) out.push('  '.repeat(depth) + role + (name ? ' "' + name + '"' : '') + (value ? ': ' + value.slice(0, 2000) : ''));
  let kids = [];
  try { kids = el.uiElements(); } catch (e) {}
  for (const k of kids) walk(k, depth + 1);
}
try { walk(p.windows[0], 0); } catch (e) {}
out.join('\n')"#;

fn mac(file: &Path, accessibility: bool) -> Result<Captured, String> {
    let info = run("osascript", &["-l", "JavaScript", "-e", MAC_WINDOW], Duration::from_secs(5))?;
    let info: Value = serde_json::from_str(info.trim()).unwrap_or(Value::Null);
    let id = info["id"].as_u64().ok_or("No window is in front to capture.")?;
    let path = file.to_string_lossy();
    run("screencapture", &["-x", "-o", &format!("-l{id}"), "-t", "png", &path], Duration::from_secs(10))
        .map_err(|_| no_image_message())?;
    let text = (accessibility && info["pid"].is_u64())
        .then(|| run("osascript", &["-l", "JavaScript", "-e", &MAC_TEXT.replace("PID", &info["pid"].to_string())], Duration::from_secs(8)).ok())
        .flatten();
    Ok(Captured {
        app: info["app"].as_str().unwrap_or_default().to_owned(),
        title: info["title"].as_str().unwrap_or_default().to_owned(),
        text,
        ..Default::default()
    })
}

// ── Windows ─────────────────────────────────────────────────────────────

/// PowerShell: the foreground window to `$args[0]` as a PNG, then
/// `{ app, title }` as JSON and, with `$args[1]` set, its UI Automation tree.
const WINDOWS_SCRIPT: &str = r#"
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text;
public class OrbitWin {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int s);
}
'@
[OrbitWin]::SetProcessDPIAware() | Out-Null
$h = [OrbitWin]::GetForegroundWindow()
$r = New-Object OrbitWin+RECT
[OrbitWin]::DwmGetWindowAttribute($h, 9, [ref]$r, 16) | Out-Null
$w = $r.Right - $r.Left; $ht = $r.Bottom - $r.Top
if ($w -le 0 -or $ht -le 0) { exit 2 }
$bmp = New-Object System.Drawing.Bitmap $w, $ht
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($r.Left, $r.Top, 0, 0, $bmp.Size)
$bmp.Save($args[0], [System.Drawing.Imaging.ImageFormat]::Png)
$t = New-Object System.Text.StringBuilder 512
[OrbitWin]::GetWindowText($h, $t, 512) | Out-Null
$procId = 0; [OrbitWin]::GetWindowThreadProcessId($h, [ref]$procId) | Out-Null
$app = (Get-Process -Id $procId -ErrorAction SilentlyContinue).ProcessName
@{ app = "$app"; title = $t.ToString() } | ConvertTo-Json -Compress
if ($args[1] -eq '1') {
  Add-Type -AssemblyName UIAutomationClient; Add-Type -AssemblyName UIAutomationTypes
  $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
  $script:n = 0
  function Walk($el, $depth) {
    if ($script:n -ge 400 -or $depth -gt 14 -or $el -eq $null) { return }
    $c = $el.Current; $name = $c.Name
    $value = ''
    try { $vp = $el.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern); $value = $vp.Current.Value } catch {}
    if ($name -or $value) {
      $script:n++
      $line = ('  ' * $depth) + $c.ControlType.ProgrammaticName.Replace('ControlType.', '')
      if ($name) { $line += ' "' + $name + '"' }
      if ($value) { $line += ': ' + $value }
      Write-Output $line
    }
    $child = $walker.GetFirstChild($el)
    while ($child -ne $null) { Walk $child ($depth + 1); $child = $walker.GetNextSibling($child) }
  }
  Walk ([System.Windows.Automation.AutomationElement]::FromHandle($h)) 0
}
"#;

fn windows(file: &Path, accessibility: bool) -> Result<Captured, String> {
    let path = file.to_string_lossy();
    let out = run(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", &format!("& {{{WINDOWS_SCRIPT}}} '{}' '{}'", path.replace('\'', "''"), u8::from(accessibility))],
        Duration::from_secs(15),
    )?;
    let mut lines = out.lines();
    let info: Value = lines.next().and_then(|l| serde_json::from_str(l.trim()).ok()).unwrap_or(Value::Null);
    let text: String = lines.collect::<Vec<_>>().join("\n");
    Ok(Captured {
        app: info["app"].as_str().unwrap_or_default().to_owned(),
        title: info["title"].as_str().unwrap_or_default().to_owned(),
        text: accessibility.then_some(text),
        ..Default::default()
    })
}

// ── Linux ───────────────────────────────────────────────────────────────

/// The desktop a Linux session runs, as far as capturing goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    Hyprland,
    Sway,
    Niri,
    Gnome,
    Kde,
    X11,
    /// Another Wayland compositor: nothing here can find its active window.
    OtherWayland,
}

impl Desktop {
    pub fn detect() -> Self {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        Self::from_env(
            !var("HYPRLAND_INSTANCE_SIGNATURE").is_empty(),
            !var("SWAYSOCK").is_empty(),
            !var("NIRI_SOCKET").is_empty(),
            &var("XDG_CURRENT_DESKTOP"),
            !var("WAYLAND_DISPLAY").is_empty(),
        )
    }

    pub fn from_env(hyprland: bool, sway: bool, niri: bool, current: &str, wayland: bool) -> Self {
        let current = current.to_ascii_uppercase();
        if hyprland {
            Self::Hyprland
        } else if sway {
            Self::Sway
        } else if niri {
            Self::Niri
        } else if current.contains("GNOME") || current.contains("UNITY") {
            Self::Gnome
        } else if current.contains("KDE") {
            Self::Kde
        } else if wayland {
            Self::OtherWayland
        } else {
            Self::X11
        }
    }

    /// The name the settings show.
    pub fn label(self) -> &'static str {
        match self {
            Self::Hyprland => "Hyprland",
            Self::Sway => "Sway",
            Self::Niri => "niri",
            Self::Gnome => "GNOME",
            Self::Kde => "KDE Plasma",
            Self::X11 => "X11",
            Self::OtherWayland => "this Wayland desktop",
        }
    }
}

fn linux(file: &Path, desktop: &Desktop) -> Result<Captured, String> {
    let path = file.to_string_lossy().into_owned();
    let limit = Duration::from_secs(10);
    match desktop {
        Desktop::Hyprland => {
            let window = hyprland_window(&run("hyprctl", &["-j", "activewindow"], limit)?).ok_or("No window has the focus.")?;
            grim(&window, &path)?;
            Ok(window.into())
        }
        Desktop::Sway => {
            let window = sway_window(&run("swaymsg", &["-t", "get_tree"], limit)?).ok_or("No window has the focus.")?;
            grim(&window, &path)?;
            Ok(window.into())
        }
        Desktop::Niri => {
            let info: Value = serde_json::from_str(&run("niri", &["msg", "--json", "focused-window"], limit)?).unwrap_or(Value::Null);
            run("niri", &["msg", "action", "screenshot-window", "--write-to-disk", "true", "--path", &path], limit)?;
            Ok(Captured {
                app: info["app_id"].as_str().unwrap_or_default().to_owned(),
                title: info["title"].as_str().unwrap_or_default().to_owned(),
                ..Default::default()
            })
        }
        Desktop::Gnome => {
            run("gnome-screenshot", &["-w", "-f", &path], limit)?;
            Ok(Captured::default())
        }
        Desktop::Kde => {
            run("spectacle", &["-a", "-b", "-n", "-o", &path], limit)?;
            Ok(Captured::default())
        }
        Desktop::X11 => {
            let id = run("xdotool", &["getactivewindow"], limit)?.trim().to_owned();
            let title = run("xdotool", &["getwindowname", &id], limit).unwrap_or_default().trim().to_owned();
            run("import", &["-window", &id, &format!("png:{path}")], limit)
                .map_err(|e| format!("{e} Install ImageMagick to capture windows."))?;
            Ok(Captured { title, ..Default::default() })
        }
        Desktop::OtherWayland => Err(
            "Orbit can’t find the active window on this Wayland desktop. Hyprland, Sway, niri, GNOME and KDE Plasma are supported.".into(),
        ),
    }
}

/// Python: the active window's AT-SPI tree (the window whose state is
/// ACTIVE, in any application on the accessibility bus), one JSON array
/// `[depth, role, name, text]` per element with a name or text, at most 400
/// elements, 14 deep, 2000 characters of text each. Exits with 3 when
/// Python has no `gi` bindings to `libatspi`.
const LINUX_TEXT: &str = r#"import json, sys
try:
    import gi
    gi.require_version('Atspi', '2.0')
    from gi.repository import Atspi
except Exception:
    sys.exit(3)
out = []
def active(el):
    try:
        return el.get_state_set().contains(Atspi.StateType.ACTIVE)
    except Exception:
        return False
def children(el):
    try:
        n = el.get_child_count()
    except Exception:
        return []
    kids = []
    for i in range(n):
        try:
            kid = el.get_child_at_index(i)
        except Exception:
            kid = None
        if kid is not None:
            kids.append(kid)
    return kids
def walk(el, depth):
    if len(out) >= 400 or depth > 14:
        return
    role = name = text = ''
    try:
        role = el.get_role_name() or ''
    except Exception:
        pass
    try:
        name = el.get_name() or el.get_description() or ''
    except Exception:
        pass
    try:
        t = el.get_text_iface()
        if t is not None:
            text = Atspi.Text.get_text(t, 0, min(Atspi.Text.get_character_count(t), 2000)) or ''
    except Exception:
        pass
    if name or text:
        out.append(json.dumps([depth, role, name, text]))
    for kid in children(el):
        walk(kid, depth + 1)
window = next((w for app in children(Atspi.get_desktop(0)) for w in children(app) if active(w)), None)
if window is not None:
    walk(window, 0)
print('\n'.join(out))
"#;

/// The text [`LINUX_TEXT`] printed, written like the other systems' trees:
/// role, `"name"` and `: text`, indented two spaces per level. Lines that
/// aren't its arrays are skipped.
pub fn atspi_text(output: &str) -> String {
    output
        .lines()
        .filter_map(|line| {
            let (depth, role, name, text): (usize, String, String, String) = serde_json::from_str(line.trim()).ok()?;
            let mut out = format!("{}{}", "  ".repeat(depth.min(14)), role_label(&role));
            if !name.is_empty() {
                out.push_str(&format!(" \"{name}\""));
            }
            if !text.is_empty() && text != name {
                out.push_str(": ");
                out.push_str(&text);
            }
            Some(out)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// An AT-SPI role name ("push button") as one word ("PushButton"), as UI
/// Automation's control types read.
fn role_label(role: &str) -> String {
    role.split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
        })
        .collect()
}

/// A window found on a wlroots-style compositor: where it is, and what.
#[derive(Clone, Debug, PartialEq)]
pub struct LinuxWindow {
    pub geometry: String,
    pub app: String,
    pub title: String,
}

impl From<LinuxWindow> for Captured {
    fn from(window: LinuxWindow) -> Self {
        Captured { app: window.app, title: window.title, ..Default::default() }
    }
}

fn grim(window: &LinuxWindow, path: &str) -> Result<(), String> {
    run("grim", &["-g", &window.geometry, path], Duration::from_secs(10)).map(|_| ())
}

/// `hyprctl -j activewindow`'s window as a `grim` geometry.
pub fn hyprland_window(json: &str) -> Option<LinuxWindow> {
    let v: Value = serde_json::from_str(json).ok()?;
    let (x, y) = (v["at"][0].as_i64()?, v["at"][1].as_i64()?);
    let (w, h) = (v["size"][0].as_i64()?, v["size"][1].as_i64()?);
    Some(LinuxWindow {
        geometry: format!("{x},{y} {w}x{h}"),
        app: v["class"].as_str().unwrap_or_default().to_owned(),
        title: v["title"].as_str().unwrap_or_default().to_owned(),
    })
}

/// The focused window in `swaymsg -t get_tree`'s tree.
pub fn sway_window(json: &str) -> Option<LinuxWindow> {
    fn find(node: &Value) -> Option<&Value> {
        if node["focused"] == true && node["type"] != "workspace" && node["type"] != "output" {
            return Some(node);
        }
        node["nodes"].as_array().into_iter().chain(node["floating_nodes"].as_array()).flatten().find_map(find)
    }
    let root: Value = serde_json::from_str(json).ok()?;
    let node = find(&root)?;
    let rect = &node["rect"];
    let app = node["app_id"].as_str().or_else(|| node["window_properties"]["class"].as_str()).unwrap_or_default();
    Some(LinuxWindow {
        geometry: format!("{},{} {}x{}", rect["x"].as_i64()?, rect["y"].as_i64()?, rect["width"].as_i64()?, rect["height"].as_i64()?),
        app: app.to_owned(),
        title: node["name"].as_str().unwrap_or_default().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktops_are_told_apart() {
        assert_eq!(Desktop::from_env(true, false, false, "Hyprland", true), Desktop::Hyprland);
        assert_eq!(Desktop::from_env(false, false, true, "niri", true), Desktop::Niri);
        assert_eq!(Desktop::from_env(false, false, false, "ubuntu:GNOME", true), Desktop::Gnome);
        assert_eq!(Desktop::from_env(false, false, false, "KDE", true), Desktop::Kde);
        assert_eq!(Desktop::from_env(false, false, false, "", false), Desktop::X11);
        assert_eq!(Desktop::from_env(false, false, false, "river", true), Desktop::OtherWayland);
    }

    #[test]
    fn compositors_name_the_focused_window() {
        let hypr = r#"{"at":[10,20],"size":[800,600],"class":"firefox","title":"Docs"}"#;
        assert_eq!(
            hyprland_window(hypr),
            Some(LinuxWindow { geometry: "10,20 800x600".into(), app: "firefox".into(), title: "Docs".into() })
        );
        let sway = r#"{"type":"root","nodes":[{"type":"output","nodes":[{"type":"workspace","focused":false,"nodes":[
            {"type":"con","focused":false,"name":"a","rect":{"x":0,"y":0,"width":1,"height":1}},
            {"type":"con","focused":true,"app_id":"foot","name":"shell","rect":{"x":5,"y":6,"width":700,"height":500}}]}]}]}"#;
        assert_eq!(sway_window(sway).map(|w| (w.geometry, w.app, w.title)), Some(("5,6 700x500".into(), "foot".into(), "shell".into())));
        assert!(hyprland_window("{}").is_none());
    }

    #[test]
    fn atspi_trees_read_like_the_other_systems() {
        let out = "[0, \"frame\", \"Notes\", \"\"]\nnot json\n[1, \"push button\", \"Save\", \"\"]\n[1, \"text\", \"\", \"Hello\"]\n[2, \"label\", \"Same\", \"Same\"]\n";
        assert_eq!(atspi_text(out), "Frame \"Notes\"\n  PushButton \"Save\"\n  Text: Hello\n    Label \"Same\"");
        assert_eq!(atspi_text(""), "");
        assert!(LINUX_TEXT.contains("Atspi.StateType.ACTIVE") && LINUX_TEXT.contains("sys.exit(3)"));
        // The script is valid Python: where Python runs, it ends cleanly
        // (an AT-SPI bus) or with 3 (no bindings), never with a syntax error.
        if let Ok(status) = Command::new("python3").args(["-c", LINUX_TEXT]).output().map(|o| o.status) {
            assert!(matches!(status.code(), Some(0 | 3)), "{status}");
        }
    }

    #[test]
    fn long_text_is_cut_on_a_line() {
        let text = "line\n".repeat(MAX_TEXT / 4);
        let cut = clip(&text);
        assert!(cut.len() < text.len() && cut.ends_with("(cut at 20 KB)"));
        assert_eq!(clip("short"), "short");
    }
}
