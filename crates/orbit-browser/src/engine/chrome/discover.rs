//! Finding a Chromium browser installed on this computer.
//!
//! Google Chrome, Chromium, Brave and Microsoft Edge all speak the DevTools
//! Protocol over a pipe. `ORBIT_CHROME` names one explicitly; otherwise the
//! usual program names are looked up on `PATH`, then the usual install
//! places of each system.
//!
//! Left out on purpose:
//! * **Snap** packages (`/snap/bin/…`): their confinement hides the dot
//!   folders under home, where Orbit keeps the preview's profile.
//! * **Flatpak** apps: `flatpak run` passes only standard input and output
//!   into the sandbox, not the descriptors 3 and 4 the pipe needs.

use std::path::{Path, PathBuf};

/// Names a Chromium browser to use instead of looking for one.
pub(crate) const ENV: &str = "ORBIT_CHROME";

/// Program names looked up on `PATH`, in order of preference.
#[cfg(target_os = "linux")]
const NAMES: &[&str] = &[
    "google-chrome-stable",
    "google-chrome",
    "chromium",
    "chromium-browser",
    "brave-browser",
    "brave",
    "microsoft-edge-stable",
    "microsoft-edge",
];
#[cfg(not(target_os = "linux"))]
const NAMES: &[&str] = &[];

/// Install places tried after `PATH`.
#[cfg(target_os = "linux")]
fn known_places(_home: Option<&Path>) -> Vec<PathBuf> {
    [
        "/opt/google/chrome/chrome",
        "/usr/lib/chromium/chromium",
        "/usr/lib/chromium-browser/chromium-browser",
        "/usr/lib64/chromium-browser/chromium-browser",
        "/opt/brave.com/brave/brave",
        "/opt/microsoft/msedge/msedge",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

#[cfg(target_os = "macos")]
fn known_places(home: Option<&Path>) -> Vec<PathBuf> {
    const APPS: &[&str] = &[
        "Google Chrome.app/Contents/MacOS/Google Chrome",
        "Chromium.app/Contents/MacOS/Chromium",
        "Brave Browser.app/Contents/MacOS/Brave Browser",
        "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ];
    let mut roots = vec![PathBuf::from("/Applications")];
    if let Some(home) = home {
        roots.push(home.join("Applications"));
    }
    roots.iter().flat_map(|root| APPS.iter().map(move |app| root.join(app))).collect()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn known_places(_home: Option<&Path>) -> Vec<PathBuf> {
    Vec::new()
}

/// What to look through: the override, `PATH`, and the home folder.
#[derive(Clone, Debug, Default)]
pub(crate) struct Search {
    pub explicit: Option<PathBuf>,
    pub path: Option<std::ffi::OsString>,
    pub home: Option<PathBuf>,
}

impl Search {
    /// This process's environment.
    pub(crate) fn from_env() -> Self {
        Self {
            explicit: std::env::var_os(ENV).filter(|v| !v.is_empty()).map(PathBuf::from),
            path: std::env::var_os("PATH"),
            home: std::env::var_os("HOME").map(PathBuf::from),
        }
    }
}

/// The browser to run, if one is installed.
pub(crate) fn find(search: &Search) -> Option<PathBuf> {
    if let Some(explicit) = &search.explicit {
        return is_executable(explicit).then(|| explicit.clone());
    }
    let dirs: Vec<PathBuf> = search.path.as_ref().map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    NAMES
        .iter()
        .flat_map(|name| dirs.iter().map(move |dir| dir.join(name)))
        .chain(known_places(search.home.as_deref()))
        .find(|candidate| is_executable(candidate) && !is_confined(candidate))
}

/// A Snap package, whose confinement hides Orbit's data folder from it:
/// under `/snap`, or a script that starts one (Ubuntu's
/// `/usr/bin/chromium-browser` runs `/snap/bin/chromium`).
fn is_confined(path: &Path) -> bool {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    [path, resolved.as_path()].iter().any(|p| p.starts_with("/snap/") || p.ends_with("snap")) || starts_a_snap(&resolved)
}

/// Whether `path` is a script that runs something under `/snap/`.
fn starts_a_snap(path: &Path) -> bool {
    use std::io::Read as _;
    let mut head = Vec::with_capacity(4096);
    let read = std::fs::File::open(path).and_then(|file| file.take(4096).read_to_end(&mut head));
    read.is_ok() && head.starts_with(b"#!") && memchr::memmem::find(&head, b"/snap/").is_some()
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// The browser's name for the interface, from its path: "Google Chrome",
/// "Chromium", "Brave", "Microsoft Edge".
pub(crate) fn display_name(path: &Path) -> &'static str {
    let text = path.to_string_lossy().to_ascii_lowercase();
    if text.contains("brave") {
        "Brave"
    } else if text.contains("edge") {
        "Microsoft Edge"
    } else if text.contains("chromium") {
        "Chromium"
    } else {
        "Google Chrome"
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn program(dir: &Path, name: &str, executable: bool) -> PathBuf {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        let mode = if executable { 0o755 } else { 0o644 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("orbit-discover-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_override_wins_and_must_exist() {
        let dir = temp_dir("override");
        let chrome = program(&dir, "my-chrome", true);
        let search = Search { explicit: Some(chrome.clone()), path: None, home: None };
        assert_eq!(find(&search), Some(chrome));
        let missing = Search { explicit: Some(dir.join("nope")), path: None, home: None };
        assert_eq!(find(&missing), None, "a wrong override finds nothing rather than something else");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn path_is_searched_in_order_of_preference() {
        let dir = temp_dir("path");
        let first = dir.join("a");
        let second = dir.join("b");
        program(&first, "chromium", true);
        let stable = program(&second, "google-chrome-stable", true);
        // Not executable: skipped.
        program(&first, "google-chrome-stable", false);
        let path = std::env::join_paths([&first, &second]).unwrap();
        let search = Search { explicit: None, path: Some(path), home: None };
        assert_eq!(find(&search), Some(stable), "Chrome before Chromium, wherever each is on PATH");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn snaps_are_left_out() {
        assert!(is_confined(Path::new("/snap/bin/chromium")));
        assert!(!is_confined(Path::new("/usr/bin/chromium")));
        // A wrapper script that starts the snap, as Ubuntu installs.
        let dir = temp_dir("snap-wrapper");
        let wrapper = dir.join("chromium-browser");
        std::fs::write(&wrapper, "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n").unwrap();
        assert!(is_confined(&wrapper));
        let plain = program(&dir, "chromium", true);
        assert!(!is_confined(&plain));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn names_follow_the_program() {
        assert_eq!(display_name(Path::new("/usr/bin/google-chrome-stable")), "Google Chrome");
        assert_eq!(display_name(Path::new("/usr/bin/chromium-browser")), "Chromium");
        assert_eq!(display_name(Path::new("/opt/brave.com/brave/brave")), "Brave");
        assert_eq!(display_name(Path::new("/opt/microsoft/msedge/msedge")), "Microsoft Edge");
    }
}
