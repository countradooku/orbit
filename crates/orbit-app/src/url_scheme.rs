//! `orbit://` links (a thread, a pairing link) open Orbit.
//!
//! * **Linux:** a desktop entry with `MimeType=x-scheme-handler/orbit;` in
//!   `$XDG_DATA_HOME/applications` (`~/.local/share/applications`), set as
//!   the scheme's handler with `xdg-mime` (or, without it, in
//!   `$XDG_CONFIG_HOME/mimeapps.list`), then `update-desktop-database`. The
//!   entry is `dev.orbit.Orbit.desktop`, the window's app id, unless the user
//!   has their own there: then a hidden `dev.orbit.Orbit.links.desktop`.
//! * **Windows:** `HKEY_CURRENT_USER\Software\Classes\orbit`, written with
//!   `reg.exe` (no administrator rights needed); the zip Orbit ships in has
//!   no installer to write it.
//! * **macOS:** the app bundle declares the scheme (`CFBundleURLTypes` in
//!   `scripts/bundle.sh`) and Launch Services registers it; the links arrive
//!   through `on_open_urls` (`main.rs`).
//!
//! A release build registers on its first start, unless another app
//! already handles `orbit://`, and keeps an entry it wrote pointing at the
//! current program; Settings › General › Links does it on request. Debug
//! builds never touch the real home: on Linux only with `XDG_DATA_HOME` and
//! `XDG_CONFIG_HOME` both set (tests and screenshots point them at a temporary
//! folder), on Windows never.
//!
//! With Orbit running, the link's second launch hands it to the running
//! window through the single-instance socket (`instance.rs`).

use std::io;
use std::path::{Path, PathBuf};
use std::process::Output;

use gpui_kit::component::button::Button;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex};
use gpui_kit::*;

use crate::settings::kit::{SettingField, SettingGroup, SettingItem};

/// The MIME type desktops give a URL scheme's handler.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const MIME: &str = "x-scheme-handler/orbit";
/// The window's app id, which Wayland compositors match to an entry by name.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const DESKTOP_ID: &str = "dev.orbit.Orbit.desktop";
/// A hidden entry for the links alone, when the user wrote their own
/// `dev.orbit.Orbit.desktop`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const LINKS_ID: &str = "dev.orbit.Orbit.links.desktop";
/// Marks an entry Orbit wrote, so Orbit only ever rewrites its own.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const GENERATED: &str = "X-Orbit-Generated=true";

/// Who opens `orbit://` links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Orbit does.
    Orbit,
    /// Another app does: its desktop entry or command.
    Other(String),
    /// Nothing does.
    Missing,
}

/// Runs a program and returns what it printed (`Err` when it could not run).
pub type Run<'a> = &'a dyn Fn(&str, &[&str]) -> io::Result<Output>;

#[cfg(any(target_os = "linux", windows))]
fn run_program(program: &str, args: &[&str]) -> io::Result<Output> {
    let mut command = std::process::Command::new(program);
    // A release build on Windows has no console: `reg.exe` would flash one.
    orbit_net::remote::no_window(&mut command);
    command.args(args).stdin(std::process::Stdio::null()).output()
}

// ── Linux ────────────────────────────────────────────────────────────────

/// Where a Linux desktop keeps per-user entries and default handlers.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Debug)]
pub struct Places {
    /// `$XDG_DATA_HOME/applications`.
    pub applications: PathBuf,
    /// `$XDG_CONFIG_HOME`, which holds `mimeapps.list`.
    pub config: PathBuf,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl Places {
    /// From the environment, falling back to the XDG defaults under the
    /// home folder. Debug builds need both variables set.
    pub fn from_env() -> Option<Self> {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let (data, config) = (var("XDG_DATA_HOME"), var("XDG_CONFIG_HOME"));
        if cfg!(debug_assertions) && (data.is_none() || config.is_none()) {
            return None;
        }
        let home = std::env::home_dir()?;
        Some(Self {
            applications: data.unwrap_or_else(|| home.join(".local/share")).join("applications"),
            config: config.unwrap_or_else(|| home.join(".config")),
        })
    }
}

/// Quotes `path` for a desktop entry's `Exec` key: in double quotes, with
/// `"`, `` ` ``, `$` and `\` escaped, then backslashes doubled for the
/// key's own string escapes, and `%` doubled for field codes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn exec_quote(path: &Path) -> String {
    let mut quoted = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The desktop entry that opens `orbit://` links with `exe`; `visible` in
/// the application menus, or hidden (the links alone).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn desktop_entry(exe: &Path, visible: bool) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Orbit\nComment=A native control surface for coding agents\n\
         Exec={} %U\nTerminal=false\nCategories=Development;\nStartupWMClass=dev.orbit.Orbit\n\
         MimeType={MIME};\n{}{GENERATED}\n",
        exec_quote(exe),
        if visible { "" } else { "NoDisplay=true\n" },
    )
}

/// The entry Orbit writes: its app id's, unless the user's own is there.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn entry_id(places: &Places) -> &'static str {
    match std::fs::read_to_string(places.applications.join(DESKTOP_ID)) {
        Ok(text) if !text.contains(GENERATED) => LINKS_ID,
        _ => DESKTOP_ID,
    }
}

/// The handler `mimeapps.list` names for the scheme.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn mimeapps_default(places: &Places) -> Option<String> {
    let text = std::fs::read_to_string(places.config.join("mimeapps.list")).ok()?;
    let mut in_defaults = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_defaults = line == "[Default Applications]";
        } else if in_defaults && let Some(value) = line.strip_prefix(MIME).and_then(|rest| rest.trim_start().strip_prefix('=')) {
            return value.split(';').map(str::trim).find(|v| !v.is_empty()).map(str::to_owned);
        }
    }
    None
}

/// Names `id` the scheme's handler in `mimeapps.list`, keeping the rest.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn set_mimeapps_default(places: &Places, id: &str) -> io::Result<()> {
    let path = places.config.join("mimeapps.list");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let entry = format!("{MIME}={id};");
    let mut out = Vec::new();
    let (mut in_defaults, mut done) = (false, false);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if in_defaults && !done {
                out.push(entry.clone());
                done = true;
            }
            in_defaults = trimmed == "[Default Applications]";
        } else if in_defaults && trimmed.strip_prefix(MIME).is_some_and(|rest| rest.trim_start().starts_with('=')) {
            if !done {
                out.push(entry.clone());
                done = true;
            }
            continue;
        }
        out.push(line.to_owned());
    }
    if in_defaults && !done {
        out.push(entry.clone());
        done = true;
    }
    if !done {
        if out.last().is_some_and(|l| !l.trim().is_empty()) {
            out.push(String::new());
        }
        out.push("[Default Applications]".into());
        out.push(entry);
    }
    std::fs::create_dir_all(&places.config)?;
    std::fs::write(path, out.join("\n") + "\n")
}

/// Who opens `orbit://` links on this Linux desktop.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn linux_status(places: &Places, run: Run) -> Status {
    let queried = run("xdg-mime", &["query", "default", MIME])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    match queried.or_else(|| mimeapps_default(places)).filter(|id| !id.is_empty()) {
        Some(id) if id == DESKTOP_ID || id == LINKS_ID => Status::Orbit,
        Some(id) => Status::Other(id),
        None => Status::Missing,
    }
}

/// Writes Orbit's desktop entry for `exe` and makes it the scheme's handler.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn linux_register(places: &Places, exe: &Path, run: Run) -> io::Result<()> {
    let id = entry_id(places);
    std::fs::create_dir_all(&places.applications)?;
    std::fs::write(places.applications.join(id), desktop_entry(exe, id == DESKTOP_ID))?;
    let set = run("xdg-mime", &["default", id, MIME]).is_ok_and(|o| o.status.success());
    if !set {
        set_mimeapps_default(places, id)?;
    }
    // Refreshes the desktop's cache of handlers; harmless when missing.
    let _ = run("update-desktop-database", &[&places.applications.to_string_lossy()]);
    Ok(())
}

/// Points an entry Orbit wrote at `exe`, when the program moved (an update
/// to another folder). Returns whether it rewrote one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn linux_refresh(places: &Places, exe: &Path) -> bool {
    let mut rewrote = false;
    for id in [DESKTOP_ID, LINKS_ID] {
        let path = places.applications.join(id);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let wanted = desktop_entry(exe, id == DESKTOP_ID);
        if text.contains(GENERATED) && text != wanted && std::fs::write(&path, wanted).is_ok() {
            rewrote = true;
        }
    }
    rewrote
}

// ── Windows ──────────────────────────────────────────────────────────────

#[cfg_attr(not(windows), allow(dead_code))]
const CLASS_KEY: &str = r"HKCU\Software\Classes\orbit";

/// The command Windows runs for a link: `"<exe>" "%1"`.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_command(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

/// Who opens `orbit://` links for this Windows user.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_status(exe: &Path, run: Run) -> Status {
    let key = format!(r"{CLASS_KEY}\shell\open\command");
    let Ok(output) = run("reg", &["query", &key, "/ve"]) else { return Status::Missing };
    if !output.status.success() {
        return Status::Missing;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let command = text.lines().find_map(|l| l.split_once("REG_SZ").map(|(_, v)| v.trim().to_owned())).unwrap_or_default();
    match command {
        c if c.eq_ignore_ascii_case(&windows_command(exe)) => Status::Orbit,
        c if c.is_empty() => Status::Missing,
        c => Status::Other(c),
    }
}

/// Makes `exe` the handler of `orbit://` links for this Windows user.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_register(exe: &Path, run: Run) -> io::Result<()> {
    let icon = format!("\"{}\",0", exe.display());
    let command = windows_command(exe);
    let (icon_key, command_key) = (format!(r"{CLASS_KEY}\DefaultIcon"), format!(r"{CLASS_KEY}\shell\open\command"));
    let steps: [&[&str]; 4] = [
        &["add", CLASS_KEY, "/ve", "/d", "URL:Orbit", "/f"],
        &["add", CLASS_KEY, "/v", "URL Protocol", "/d", "", "/f"],
        &["add", &icon_key, "/ve", "/d", &icon, "/f"],
        &["add", &command_key, "/ve", "/d", &command, "/f"],
    ];
    for args in steps {
        let output = run("reg", args)?;
        if !output.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_owned()));
        }
    }
    Ok(())
}

// ── This computer ────────────────────────────────────────────────────────

/// Whether this platform registers from here (macOS does it from the
/// bundle).
pub fn supported() -> bool {
    cfg!(any(target_os = "linux", windows))
}

/// Who opens `orbit://` links here, or why Orbit can't tell.
pub fn status() -> Result<Status, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(target_os = "linux")]
    {
        let places = Places::from_env().ok_or_else(debug_refusal)?;
        let _ = &exe;
        Ok(linux_status(&places, &run_program))
    }
    #[cfg(windows)]
    {
        Ok(windows_status(&exe, &run_program))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = exe;
        Err("The app bundle registers orbit:// links.".into())
    }
}

/// Makes Orbit open `orbit://` links here.
pub fn register() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(target_os = "linux")]
    {
        let places = Places::from_env().ok_or_else(debug_refusal)?;
        linux_register(&places, &exe, &run_program).map_err(|e| e.to_string())
    }
    #[cfg(windows)]
    {
        if cfg!(debug_assertions) {
            return Err(debug_refusal());
        }
        windows_register(&exe, &run_program).map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = exe;
        Err("The app bundle registers orbit:// links.".into())
    }
}

#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn debug_refusal() -> String {
    if cfg!(windows) {
        "A debug build doesn’t register orbit:// links; a release build does.".into()
    } else {
        "A debug build registers orbit:// links only with XDG_DATA_HOME and XDG_CONFIG_HOME set.".into()
    }
}

/// A release build's start: registers once, unless another app opens the
/// links, and keeps an entry Orbit wrote pointing at this program.
pub fn on_start(cx: &mut App) {
    if cfg!(debug_assertions) || !supported() || std::env::var_os("ORBIT_NO_URL_SCHEME").is_some() {
        return;
    }
    let offered = crate::prefs::get(cx).url_scheme_offered;
    let task = cx.background_spawn(async move {
        #[cfg(target_os = "linux")]
        if let (Some(places), Ok(exe)) = (Places::from_env(), std::env::current_exe()) {
            linux_refresh(&places, &exe);
        }
        if offered {
            return;
        }
        if status() == Ok(Status::Missing)
            && let Err(err) = register()
        {
            log::warn!("couldn’t register orbit:// links: {err}");
        }
        #[cfg(windows)]
        if let (Ok(Status::Other(command)), Ok(exe)) = (status(), std::env::current_exe())
            && command.to_ascii_lowercase().contains("orbit-desktop")
        {
            // An earlier Orbit, since moved: point the links at this one.
            let _ = windows_register(&exe, &run_program);
        }
    });
    cx.spawn(async move |cx| {
        task.await;
        cx.update(|cx| crate::prefs::update(cx, |p| p.url_scheme_offered = true));
    })
    .detach();
}

// ── Settings › General › Links ───────────────────────────────────────────

/// The status as last read, and the last error.
#[derive(Default)]
struct Model {
    status: Option<Result<Status, String>>,
    reading: bool,
}

impl Global for Model {}

fn refresh(cx: &mut App) {
    if std::mem::replace(&mut cx.default_global::<Model>().reading, true) {
        return;
    }
    let task = cx.background_spawn(async { status() });
    cx.spawn(async move |cx| {
        let status = task.await;
        cx.update(|cx| {
            let model = cx.default_global::<Model>();
            model.status = Some(status);
            model.reading = false;
            cx.refresh_windows();
        });
    })
    .detach();
}

fn make_default(cx: &mut App) {
    let task = cx.background_spawn(async { register().and_then(|_| status()) });
    cx.default_global::<Model>().reading = true;
    cx.spawn(async move |cx| {
        let status = task.await;
        cx.update(|cx| {
            let model = cx.default_global::<Model>();
            model.status = Some(status);
            model.reading = false;
            crate::prefs::update(cx, |p| p.url_scheme_offered = true);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Who opens the links now, in a few words.
fn describe(status: Option<&Result<Status, String>>) -> String {
    match status {
        None => "Checking…".to_owned(),
        Some(Ok(Status::Orbit)) => "Orbit opens them.".to_owned(),
        Some(Ok(Status::Other(app))) => format!("{app} opens them now."),
        Some(Ok(Status::Missing)) => "Nothing opens them yet.".to_owned(),
        Some(Err(err)) => err.clone(),
    }
}

pub fn settings_groups() -> Vec<SettingGroup> {
    if !supported() {
        return Vec::new();
    }
    let field = SettingField::render(|_, _, cx| {
        if cx.try_global::<Model>().is_none_or(|m| m.status.is_none() && !m.reading) {
            refresh(cx);
        }
        let model = cx.default_global::<Model>();
        let registered = matches!(model.status, Some(Ok(Status::Orbit)));
        let busy = model.reading;
        let failed = matches!(model.status, Some(Err(_)));
        let said = describe(model.status.as_ref());
        h_flex()
            .gap_3()
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child(said))
            .when(!registered, |row| {
                row.child(
                    Button::new("url-scheme-register")
                        .small()
                        .label("Make Orbit open orbit:// links")
                        .disabled(busy || failed)
                        .on_click(|_, _, cx| make_default(cx)),
                )
            })
    });
    let item = SettingItem::new("orbit:// links", field)
        .description("Pairing links and links to a thread open in the running Orbit, from a browser, a chat or another app.")
        .keywords(["url", "scheme", "deep link", "protocol", "handler", "pairing link", "xdg-mime", "registry"]);
    vec![SettingGroup::new().title("Links").item(item)]
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::RefCell;
    use std::io;
    use std::os::unix::process::ExitStatusExt as _;
    use std::path::Path;
    use std::process::Output;

    use super::{
        CLASS_KEY, DESKTOP_ID, GENERATED, LINKS_ID, Places, Status, desktop_entry, exec_quote, linux_refresh, linux_register,
        linux_status, mimeapps_default, set_mimeapps_default, windows_command, windows_register, windows_status,
    };

    fn output(ok: bool, stdout: &str) -> Output {
        Output { status: std::process::ExitStatus::from_raw(if ok { 0 } else { 1 << 8 }), stdout: stdout.into(), stderr: Vec::new() }
    }

    fn places(dir: &Path) -> Places {
        Places { applications: dir.join("data/applications"), config: dir.join("config") }
    }

    #[test]
    fn the_desktop_entry_opens_links_with_this_program() {
        let entry = desktop_entry(Path::new("/opt/Orbit 1/orbit-desktop"), true);
        assert!(entry.contains("Exec=\"/opt/Orbit 1/orbit-desktop\" %U\n"), "{entry}");
        assert!(entry.contains("MimeType=x-scheme-handler/orbit;\n"));
        assert!(!entry.contains("NoDisplay"));
        assert!(desktop_entry(Path::new("/x"), false).contains("NoDisplay=true\n"));
        // Quoting: `$` and `"` escaped (and the escape doubled), `%` doubled.
        assert_eq!(exec_quote(Path::new("/a$b\"c%d")), r#""/a\\$b\\"c%%d""#);
    }

    #[test]
    fn registering_writes_the_entry_and_names_it_the_handler() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        let calls = RefCell::new(Vec::new());
        let run = |program: &str, args: &[&str]| -> io::Result<Output> {
            calls.borrow_mut().push(format!("{program} {}", args.join(" ")));
            Ok(output(true, ""))
        };
        assert_eq!(linux_status(&places, &|_, _| Err(io::ErrorKind::NotFound.into())), Status::Missing);
        linux_register(&places, Path::new("/opt/orbit/orbit-desktop"), &run).unwrap();
        let entry = std::fs::read_to_string(places.applications.join(DESKTOP_ID)).unwrap();
        assert!(entry.contains("Exec=\"/opt/orbit/orbit-desktop\" %U") && entry.contains(GENERATED));
        let calls = calls.into_inner();
        assert_eq!(calls[0], "xdg-mime default dev.orbit.Orbit.desktop x-scheme-handler/orbit");
        assert!(calls[1].starts_with("update-desktop-database "), "{calls:?}");
        let query = |id: &'static str| move |_: &str, _: &[&str]| Ok(output(true, id));
        assert_eq!(linux_status(&places, &query("dev.orbit.Orbit.desktop\n")), Status::Orbit);
        assert_eq!(linux_status(&places, &query("other.desktop\n")), Status::Other("other.desktop".into()));
        assert_eq!(linux_status(&places, &query("")), Status::Missing);
    }

    #[test]
    fn without_xdg_mime_the_handler_goes_in_mimeapps_list() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        std::fs::create_dir_all(&places.config).unwrap();
        std::fs::write(
            places.config.join("mimeapps.list"),
            "[Added Associations]\ntext/plain=gedit.desktop;\n\n[Default Applications]\nx-scheme-handler/orbit=old.desktop;\ntext/html=firefox.desktop;\n",
        )
        .unwrap();
        let missing = |_: &str, _: &[&str]| -> io::Result<Output> { Err(io::ErrorKind::NotFound.into()) };
        assert_eq!(linux_status(&places, &missing), Status::Other("old.desktop".into()));
        linux_register(&places, Path::new("/opt/orbit/orbit-desktop"), &missing).unwrap();
        let list = std::fs::read_to_string(places.config.join("mimeapps.list")).unwrap();
        assert_eq!(
            list,
            "[Added Associations]\ntext/plain=gedit.desktop;\n\n[Default Applications]\nx-scheme-handler/orbit=dev.orbit.Orbit.desktop;\ntext/html=firefox.desktop;\n"
        );
        assert_eq!(linux_status(&places, &missing), Status::Orbit);
        // A list without the section gains it.
        std::fs::write(places.config.join("mimeapps.list"), "[Added Associations]\n").unwrap();
        set_mimeapps_default(&places, LINKS_ID).unwrap();
        assert_eq!(mimeapps_default(&places).as_deref(), Some(LINKS_ID));
    }

    #[test]
    fn a_users_own_entry_is_kept_and_a_moved_program_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        std::fs::create_dir_all(&places.applications).unwrap();
        let own = "[Desktop Entry]\nName=My Orbit\nExec=orbit-desktop\n";
        std::fs::write(places.applications.join(DESKTOP_ID), own).unwrap();
        let ok = |_: &str, _: &[&str]| Ok(output(true, ""));
        linux_register(&places, Path::new("/opt/orbit/orbit-desktop"), &ok).unwrap();
        assert_eq!(std::fs::read_to_string(places.applications.join(DESKTOP_ID)).unwrap(), own, "the user's entry is theirs");
        let links = std::fs::read_to_string(places.applications.join(LINKS_ID)).unwrap();
        assert!(links.contains("NoDisplay=true"));
        // The program moved: Orbit's entry follows; the user's stays.
        assert!(linux_refresh(&places, Path::new("/new/orbit-desktop")));
        assert!(std::fs::read_to_string(places.applications.join(LINKS_ID)).unwrap().contains("Exec=\"/new/orbit-desktop\" %U"));
        assert_eq!(std::fs::read_to_string(places.applications.join(DESKTOP_ID)).unwrap(), own);
        assert!(!linux_refresh(&places, Path::new("/new/orbit-desktop")), "nothing to do the second time");
    }

    #[test]
    fn windows_registers_the_class_under_the_user() {
        let calls = RefCell::new(Vec::new());
        let run = |program: &str, args: &[&str]| -> io::Result<Output> {
            calls.borrow_mut().push((program.to_owned(), args.iter().map(|a| a.to_string()).collect::<Vec<_>>()));
            Ok(output(true, ""))
        };
        let exe = Path::new(r"C:\Users\ana\Orbit\orbit-desktop.exe");
        windows_register(exe, &run).unwrap();
        let calls = calls.into_inner();
        assert_eq!(calls.len(), 4);
        assert!(calls.iter().all(|(p, a)| p == "reg" && a[0] == "add" && a.last().unwrap() == "/f"));
        assert_eq!(calls[1].1[1..5], [r"HKCU\Software\Classes\orbit", "/v", "URL Protocol", "/d"]);
        assert_eq!(calls[3].1[1], r"HKCU\Software\Classes\orbit\shell\open\command");
        assert_eq!(calls[3].1[4], r#""C:\Users\ana\Orbit\orbit-desktop.exe" "%1""#);
        let answer = |text: String| move |_: &str, _: &[&str]| Ok(output(true, &text));
        let query = format!("\r\n{CLASS_KEY}\\shell\\open\\command\r\n    (Default)    REG_SZ    {}\r\n", windows_command(exe));
        assert_eq!(windows_status(exe, &answer(query)), Status::Orbit);
        let other = "    (Default)    REG_SZ    \"C:\\Other\\app.exe\" \"%1\"\r\n".to_owned();
        assert_eq!(windows_status(exe, &answer(other)), Status::Other("\"C:\\Other\\app.exe\" \"%1\"".into()));
        assert_eq!(windows_status(exe, &|_, _| Ok(output(false, ""))), Status::Missing);
    }
}
