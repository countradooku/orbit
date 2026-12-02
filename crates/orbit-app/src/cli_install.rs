//! Installing the `orbit` command line tool: the `orbit` program that ships
//! beside this app, put on PATH.
//!
//! * macOS and Linux: a symbolic link named `orbit` in `/usr/local/bin`
//!   when that folder can be written without asking for a password (it can
//!   with Homebrew on Intel Macs), else in `~/.local/bin`, which most shells
//!   have on PATH. The link follows the app when it updates in place.
//!   Removing it removes only a link that points into this app.
//! * Windows: the app's folder is added to the user's PATH (no
//!   administrator rights); removing takes it out again.

use std::path::{Path, PathBuf};

/// The program's file name.
pub const PROGRAM: &str = if cfg!(windows) { "orbit.exe" } else { "orbit" };

/// The `orbit` program beside this app, if the bundle has one.
pub fn bundled() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let program = exe.parent()?.join(PROGRAM);
    program.is_file().then_some(program)
}

/// Whether the tool is installed, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// This build has no `orbit` beside it (a development build).
    NotBundled,
    /// Not on PATH through Orbit.
    NotInstalled,
    /// Installed at this link (or, on Windows, this folder on PATH).
    Installed(PathBuf),
    /// Something else named `orbit` is at the place Orbit would use.
    Taken(PathBuf),
}

/// Where the link goes: the first of `candidates` that can be written,
/// creating the last one (`~/.local/bin`) when needed.
#[cfg_attr(windows, allow(dead_code))]
fn link_dir(candidates: &[PathBuf]) -> Option<PathBuf> {
    for dir in candidates {
        if dir.is_dir() && writable(dir) {
            return Some(dir.clone());
        }
    }
    candidates.last().cloned()
}

#[cfg_attr(windows, allow(dead_code))]
fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".orbit-write-test-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// The folders tried for the link, in order.
#[cfg_attr(windows, allow(dead_code))]
pub fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(target_os = "macos") {
        out.push(PathBuf::from("/usr/local/bin"));
    }
    if let Some(home) = std::env::home_dir() {
        out.push(home.join(".local/bin"));
    }
    out
}

/// What `candidates` hold for `program` (the bundled one).
#[cfg_attr(windows, allow(dead_code))]
pub fn status_in(candidates: &[PathBuf], program: &Path) -> Status {
    let mut taken = None;
    for dir in candidates {
        let link = dir.join(PROGRAM);
        match std::fs::read_link(&link) {
            Ok(target) if same(&target, program) => return Status::Installed(link),
            Ok(_) => taken = taken.or(Some(link)),
            Err(_) if link.exists() => taken = taken.or(Some(link)),
            Err(_) => {}
        }
    }
    match taken {
        Some(link) => Status::Taken(link),
        None => Status::NotInstalled,
    }
}

#[cfg_attr(windows, allow(dead_code))]
fn same(a: &Path, b: &Path) -> bool {
    a == b || (std::fs::canonicalize(a).ok().is_some() && std::fs::canonicalize(a).ok() == std::fs::canonicalize(b).ok())
}

/// Links `program` as `orbit` in the first usable candidate. Returns the
/// link.
#[cfg_attr(windows, allow(dead_code))]
pub fn install_in(candidates: &[PathBuf], program: &Path) -> Result<PathBuf, String> {
    if let Status::Installed(link) = status_in(candidates, program) {
        return Ok(link);
    }
    let dir = link_dir(candidates).ok_or("There is no folder to put the command in.")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn’t create {}: {e}", dir.display()))?;
    let link = dir.join(PROGRAM);
    if link.symlink_metadata().is_ok() {
        return Err(format!("{} already exists and isn’t Orbit’s. Remove it first, or keep using it.", link.display()));
    }
    symlink(program, &link).map_err(|e| format!("Couldn’t create {}: {e}", link.display()))?;
    Ok(link)
}

/// Removes the link, only when it points to `program`.
#[cfg_attr(windows, allow(dead_code))]
pub fn uninstall_in(candidates: &[PathBuf], program: &Path) -> Result<(), String> {
    match status_in(candidates, program) {
        Status::Installed(link) => std::fs::remove_file(&link).map_err(|e| format!("Couldn’t remove {}: {e}", link.display())),
        _ => Ok(()),
    }
}

#[cfg(unix)]
fn symlink(program: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(program, link)
}

#[cfg(windows)]
#[allow(dead_code)]
fn symlink(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("Windows uses the user's PATH instead"))
}

/// `dir` added to (or, with `add` false, taken out of) a `;`-separated
/// PATH value, compared without case and trailing separators.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn edit_path_list(path: &str, dir: &str, add: bool) -> String {
    let norm = |p: &str| p.trim().trim_end_matches(['\\', '/']).to_ascii_lowercase();
    let wanted = norm(dir);
    let mut parts: Vec<&str> = path.split(';').filter(|p| !p.trim().is_empty() && norm(p) != wanted).collect();
    if add {
        parts.push(dir);
    }
    parts.join(";")
}

/// The current status of this app's tool.
pub fn status() -> Status {
    match bundled() {
        Some(program) => platform::status(&program),
        None => Status::NotBundled,
    }
}

/// Installs this app's tool; returns what to tell the user.
pub fn install() -> Result<String, String> {
    platform::install(&bundled().ok_or("This build of Orbit has no orbit command beside it.")?)
}

pub fn uninstall() -> Result<(), String> {
    platform::uninstall(&bundled().ok_or("This build of Orbit has no orbit command beside it.")?)
}

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    use super::{Status, candidates, install_in, status_in, uninstall_in};

    pub fn status(program: &Path) -> Status {
        status_in(&candidates(), program)
    }

    pub fn install(program: &Path) -> Result<String, String> {
        let link = install_in(&candidates(), program)?;
        let dir = link.parent().map(Path::to_path_buf).unwrap_or_default();
        let on_path = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d == dir));
        Ok(if on_path || dir == Path::new("/usr/local/bin") {
            format!("Installed {}. Run orbit in a new terminal.", link.display())
        } else {
            format!("Installed {}. If a new terminal can’t find orbit, add {} to your PATH.", link.display(), dir.display())
        })
    }

    pub fn uninstall(program: &Path) -> Result<(), String> {
        uninstall_in(&candidates(), program)
    }
}

#[cfg(windows)]
mod platform {
    use std::path::{Path, PathBuf};

    use super::{Status, edit_path_list};

    fn folder(program: &Path) -> String {
        program.parent().map(|d| d.display().to_string()).unwrap_or_default()
    }

    pub fn status(program: &Path) -> Status {
        let dir = folder(program);
        let user_path = user_path().unwrap_or_default();
        let on = user_path.split(';').any(|p| p.trim().trim_end_matches('\\').eq_ignore_ascii_case(dir.trim_end_matches('\\')));
        if on { Status::Installed(PathBuf::from(dir)) } else { Status::NotInstalled }
    }

    pub fn install(program: &Path) -> Result<String, String> {
        set_user_path(&edit_path_list(&user_path().unwrap_or_default(), &folder(program), true))?;
        Ok("Added Orbit’s folder to your PATH. Open a new terminal and run orbit.".into())
    }

    pub fn uninstall(program: &Path) -> Result<(), String> {
        set_user_path(&edit_path_list(&user_path().unwrap_or_default(), &folder(program), false))
    }

    fn powershell(script: &str) -> Result<String, String> {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Couldn’t run PowerShell: {e}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }

    fn user_path() -> Option<String> {
        powershell("[Environment]::GetEnvironmentVariable('Path','User')").ok()
    }

    fn set_user_path(value: &str) -> Result<(), String> {
        // SetEnvironmentVariable broadcasts the change, so new terminals
        // see it.
        let quoted = value.replace('\'', "''");
        powershell(&format!("[Environment]::SetEnvironmentVariable('Path','{quoted}','User')")).map(|_| ())
    }
}

/// Settings › General › Command line: where `orbit` is, with Install or
/// Remove.
pub fn settings_group() -> crate::settings::kit::SettingGroup {
    use crate::settings::kit::{SettingField, SettingGroup, SettingItem};
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
    use gpui_kit::*;
    let field = SettingField::render(|_, _, cx| {
        let status = status();
        let (text, button) = match &status {
            Status::NotBundled => ("This build has no orbit command beside it.".to_owned(), None),
            Status::NotInstalled => ("Not on PATH".to_owned(), Some(("Install", true))),
            Status::Installed(at) => (format!("Installed at {}", at.display()), Some(("Remove", false))),
            Status::Taken(at) => (format!("{} is another program", at.display()), None),
        };
        h_flex()
            .gap_2()
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(text))
            .children(button.map(|(label, install)| {
                Button::new("cli-install").outline().small().label(label).on_click(move |_, window, cx| {
                    if install {
                        window.dispatch_action(Box::new(crate::actions::InstallCli), cx);
                    } else {
                        window.dispatch_action(Box::new(crate::actions::UninstallCli), cx);
                    }
                    cx.refresh_windows();
                })
            }))
    });
    let description = if cfg!(windows) {
        "Adds Orbit’s folder to your PATH, so a terminal runs orbit: threads, sends, usage and more from the shell (docs/CLI.md)."
    } else {
        "Links orbit into /usr/local/bin when that needs no password, else ~/.local/bin, so a terminal runs it: threads, sends, usage and more from the shell (docs/CLI.md)."
    };
    SettingGroup::new().title("Command line").item(
        SettingItem::new("orbit command", field).description(description).keywords(["cli", "terminal", "path", "shell", "install"]),
    )
}

#[cfg(test)]
mod tests {
    use super::{PROGRAM, Status, edit_path_list, install_in, status_in, uninstall_in};

    #[test]
    fn windows_path_lists_gain_and_lose_the_folder_once() {
        let path = r"C:\Windows;C:\Tools\;";
        assert_eq!(edit_path_list(path, r"C:\Orbit", true), r"C:\Windows;C:\Tools\;C:\Orbit");
        assert_eq!(edit_path_list(r"C:\Windows;c:\orbit\", r"C:\Orbit", true), r"C:\Windows;C:\Orbit");
        assert_eq!(edit_path_list(r"C:\Windows;C:\Orbit", r"C:\orbit", false), r"C:\Windows");
    }

    #[cfg(unix)]
    #[test]
    fn the_link_goes_in_the_first_writable_folder_and_only_ours_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("Orbit.app");
        std::fs::create_dir_all(&app).unwrap();
        let program = app.join(PROGRAM);
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        let missing = root.path().join("no-such-dir");
        let local = root.path().join("home/.local/bin");
        let candidates = vec![missing.clone(), local.clone()];
        assert_eq!(status_in(&candidates, &program), Status::NotInstalled);
        let link = install_in(&candidates, &program).unwrap();
        assert_eq!(link, local.join(PROGRAM), "the missing folder is skipped, the last one created");
        assert_eq!(std::fs::read_link(&link).unwrap(), program);
        assert_eq!(status_in(&candidates, &program), Status::Installed(link.clone()));
        assert_eq!(install_in(&candidates, &program).unwrap(), link, "installing twice is fine");
        uninstall_in(&candidates, &program).unwrap();
        assert!(link.symlink_metadata().is_err());

        // Someone else's orbit stays.
        std::fs::write(local.join(PROGRAM), "other").unwrap();
        assert_eq!(status_in(&candidates, &program), Status::Taken(local.join(PROGRAM)));
        assert!(install_in(&candidates, &program).unwrap_err().contains("isn’t Orbit’s"));
        uninstall_in(&candidates, &program).unwrap();
        assert_eq!(std::fs::read_to_string(local.join(PROGRAM)).unwrap(), "other");
    }
}
