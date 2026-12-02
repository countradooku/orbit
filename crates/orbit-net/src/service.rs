//! The background host as a login service: a systemd user unit on Linux, a
//! launch agent on macOS, a logon entry on Windows.
//!
//! Without it the host starts with the window and, per "Keep agents
//! running", outlives it ([`crate::host`]). Installed, it starts when the
//! user logs in, before any window, and keeps running (`orbitd --local
//! --service`): automations fire, shared devices reach this computer, and
//! the window finds it already there. The service manager starts it again
//! if it stops, which is also how an update's "restart when idle" lands
//! on the new binary.
//!
//! * **Linux:** `~/.config/systemd/user/orbit-host.service`, enabled with
//!   `systemctl --user enable --now` (`Restart=always`). It runs while the
//!   user is logged in; `loginctl enable-linger` keeps it after logout.
//! * **macOS:** `~/Library/LaunchAgents/dev.orbit.host.plist`
//!   (`RunAtLoad`, `KeepAlive`), loaded with `launchctl bootstrap gui/<uid>`.
//! * **Windows:** a value under `HKCU\…\CurrentVersion\Run` that starts
//!   the window's program with `--start-host`, which starts the host
//!   detached and exits (no console window). Deliberately not a Windows
//!   service: a service runs in session 0 as another account, without the
//!   user's profile, where the agents' CLIs keep their sign-ins.
//!
//! Every system call goes through a [`Runner`], so tests check the exact
//! commands without touching the system.

use std::io;
use std::path::{Path, PathBuf};

/// The systemd unit's name.
pub const SYSTEMD_UNIT: &str = "orbit-host.service";
/// The launch agent's label.
pub const LAUNCHD_LABEL: &str = "dev.orbit.host";
/// The `Run` value's name on Windows.
pub const RUN_VALUE: &str = "OrbitHost";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// The flag the window's program takes to start the host and exit
/// (Windows).
pub const START_HOST_FLAG: &str = "--start-host";

/// Which service manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manager {
    Systemd,
    Launchd,
    WindowsRun,
}

impl Manager {
    /// This system's, if it has one Orbit knows.
    pub fn current() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(Self::Launchd)
        } else if cfg!(windows) {
            Some(Self::WindowsRun)
        } else if cfg!(target_os = "linux") {
            Some(Self::Systemd)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Systemd => "systemd user service",
            Self::Launchd => "launch agent",
            Self::WindowsRun => "sign-in item",
        }
    }
}

/// Runs a system command: whether it succeeded, and what it printed.
pub trait Runner {
    fn run(&self, argv: &[String]) -> io::Result<(bool, String)>;
}

/// The real system.
pub struct System;

impl Runner for System {
    fn run(&self, argv: &[String]) -> io::Result<(bool, String)> {
        let (program, args) = argv.split_first().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "nothing to run"))?;
        let mut cmd = std::process::Command::new(program);
        cmd.args(args).stdin(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let output = cmd.output()?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        Ok((output.status.success(), text))
    }
}

/// Where the service lives and how it is run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub manager: Manager,
    /// The unit or plist written (none on Windows: a registry value).
    pub file: Option<PathBuf>,
    pub contents: String,
    /// The command line the service runs.
    pub command: Vec<String>,
}

/// What a plan needs to know.
#[derive(Clone, Debug)]
pub struct Target {
    /// `orbitd`.
    pub host: PathBuf,
    /// The window's program (Windows starts the host through it).
    pub app: Option<PathBuf>,
    pub data_dir: PathBuf,
    /// The user's home folder.
    pub home: PathBuf,
    /// `XDG_CONFIG_HOME`, when set.
    pub config_home: Option<PathBuf>,
    /// The user id (`gui/<uid>` on macOS).
    pub uid: u32,
}

impl Target {
    /// This user, with the host binary next to this program and the app's
    /// program if it is there.
    pub fn here(host: PathBuf, data_dir: PathBuf) -> Option<Self> {
        let home = dirs::home_dir()?;
        let app = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join(if cfg!(windows) { "orbit-desktop.exe" } else { "orbit-desktop" })))
            .filter(|p| p.is_file());
        Some(Self {
            host,
            app,
            data_dir,
            home,
            config_home: std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from),
            uid: uid(),
        })
    }
}

#[cfg(unix)]
fn uid() -> u32 {
    // SAFETY: getuid cannot fail and touches nothing.
    unsafe { libc::getuid() }
}

#[cfg(not(unix))]
fn uid() -> u32 {
    0
}

/// The host's arguments as a service.
fn host_args(target: &Target) -> Vec<String> {
    vec![
        target.host.display().to_string(),
        "--local".into(),
        "--service".into(),
        "--data".into(),
        target.data_dir.display().to_string(),
    ]
}

/// How `manager` would run the host for `target`.
pub fn plan(manager: Manager, target: &Target) -> Result<Plan, String> {
    match manager {
        Manager::Systemd => {
            let command = host_args(target);
            let exec = command.iter().map(|a| systemd_quote(a)).collect::<Vec<_>>().join(" ");
            let contents = format!(
                "# Written by Orbit (Settings › General › Background, or `orbit service install`).\n\
                 [Unit]\n\
                 Description=Orbit background host (agents, terminals, automations)\n\
                 After=network-online.target\n\
                 \n\
                 [Service]\n\
                 Type=simple\n\
                 ExecStart={exec}\n\
                 Restart=always\n\
                 RestartSec=2\n\
                 \n\
                 [Install]\n\
                 WantedBy=default.target\n"
            );
            let config = target.config_home.clone().unwrap_or_else(|| target.home.join(".config"));
            Ok(Plan { manager, file: Some(config.join("systemd/user").join(SYSTEMD_UNIT)), contents, command })
        }
        Manager::Launchd => {
            let command = host_args(target);
            let args: String = command.iter().map(|a| format!("    <string>{}</string>\n", xml_escape(a))).collect();
            let log = target.data_dir.join("logs").join("orbitd-service.log");
            let contents = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <!-- Written by Orbit (Settings › General › Background, or `orbit service install`). -->\n\
                 <plist version=\"1.0\">\n<dict>\n\
                 \x20 <key>Label</key><string>{LAUNCHD_LABEL}</string>\n\
                 \x20 <key>ProgramArguments</key>\n  <array>\n{args}  </array>\n\
                 \x20 <key>RunAtLoad</key><true/>\n\
                 \x20 <key>KeepAlive</key><true/>\n\
                 \x20 <key>ProcessType</key><string>Interactive</string>\n\
                 \x20 <key>StandardErrorPath</key><string>{}</string>\n\
                 </dict>\n</plist>\n",
                xml_escape(&log.display().to_string())
            );
            Ok(Plan {
                manager,
                file: Some(target.home.join("Library/LaunchAgents").join(format!("{LAUNCHD_LABEL}.plist"))),
                contents,
                command,
            })
        }
        Manager::WindowsRun => {
            let app = target.app.as_ref().ok_or("Orbit’s program (orbit-desktop.exe) isn’t next to this one, so nothing can start the host at sign-in.")?;
            let command = vec![app.display().to_string(), START_HOST_FLAG.into()];
            let contents = command.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(" ");
            Ok(Plan { manager, file: None, contents, command })
        }
    }
}

/// Whether the service is installed and running.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServiceState {
    pub installed: bool,
    /// Whether the manager says it runs now (`None`: it can't tell).
    pub running: Option<bool>,
    /// "systemd user service", …
    pub kind: String,
    /// The unit or plist, or the registry value.
    pub location: String,
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

fn run_checked(runner: &dyn Runner, command: Vec<String>) -> Result<String, String> {
    match runner.run(&command) {
        Ok((true, out)) => Ok(out),
        Ok((false, out)) => Err(format!("`{}` failed: {}", command.join(" "), out.trim())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Err(format!("`{}` isn’t on this system.", command[0])),
        Err(err) => Err(format!("`{}`: {err}", command.join(" "))),
    }
}

fn location(plan: &Plan) -> String {
    match &plan.file {
        Some(file) => file.display().to_string(),
        None => format!(r"{RUN_KEY}\{RUN_VALUE}"),
    }
}

/// Writes the service and starts it now.
pub fn install(plan: &Plan, target: &Target, runner: &dyn Runner) -> Result<ServiceState, String> {
    if let Some(file) = &plan.file {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("Couldn’t create {}: {e}", dir.display()))?;
        }
        std::fs::write(file, &plan.contents).map_err(|e| format!("Couldn’t write {}: {e}", file.display()))?;
    }
    match plan.manager {
        Manager::Systemd => {
            run_checked(runner, argv(&["systemctl", "--user", "daemon-reload"]))?;
            run_checked(runner, argv(&["systemctl", "--user", "enable", "--now", SYSTEMD_UNIT]))?;
        }
        Manager::Launchd => {
            let domain = format!("gui/{}", target.uid);
            // Loaded already (an older plist): unload it first, quietly.
            let _ = runner.run(&argv(&["launchctl", "bootout", &format!("{domain}/{LAUNCHD_LABEL}")]));
            let file = plan.file.as_ref().map(|f| f.display().to_string()).unwrap_or_default();
            run_checked(runner, argv(&["launchctl", "bootstrap", &domain, &file]))?;
        }
        Manager::WindowsRun => {
            run_checked(runner, argv(&["reg", "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &plan.contents, "/f"]))?;
            // Started now as at sign-in.
            let _ = runner.run(&plan.command);
        }
    }
    Ok(status(plan, target, runner))
}

/// Stops the service and removes it. The host it ran stops too; the
/// window starts its own again when it needs one.
pub fn uninstall(plan: &Plan, target: &Target, runner: &dyn Runner) -> Result<ServiceState, String> {
    match plan.manager {
        Manager::Systemd => {
            let _ = runner.run(&argv(&["systemctl", "--user", "disable", "--now", SYSTEMD_UNIT]));
        }
        Manager::Launchd => {
            let _ = runner.run(&argv(&["launchctl", "bootout", &format!("gui/{}/{LAUNCHD_LABEL}", target.uid)]));
        }
        Manager::WindowsRun => {
            let (present, _) = runner.run(&argv(&["reg", "query", RUN_KEY, "/v", RUN_VALUE])).unwrap_or((false, String::new()));
            if present {
                run_checked(runner, argv(&["reg", "delete", RUN_KEY, "/v", RUN_VALUE, "/f"]))?;
            }
        }
    }
    if let Some(file) = &plan.file {
        match std::fs::remove_file(file) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("Couldn’t remove {}: {err}", file.display())),
        }
        if plan.manager == Manager::Systemd {
            let _ = runner.run(&argv(&["systemctl", "--user", "daemon-reload"]));
        }
    }
    Ok(status(plan, target, runner))
}

/// Whether the service is installed (its file or value is there) and runs.
pub fn status(plan: &Plan, target: &Target, runner: &dyn Runner) -> ServiceState {
    let kind = plan.manager.label().to_owned();
    let location = location(plan);
    let (installed, running) = match plan.manager {
        Manager::Systemd => {
            let installed = plan.file.as_ref().is_some_and(|f| f.is_file());
            let running = runner
                .run(&argv(&["systemctl", "--user", "is-active", SYSTEMD_UNIT]))
                .ok()
                .map(|(_, out)| out.trim() == "active");
            (installed, running)
        }
        Manager::Launchd => {
            let installed = plan.file.as_ref().is_some_and(|f| f.is_file());
            let running = runner
                .run(&argv(&["launchctl", "print", &format!("gui/{}/{LAUNCHD_LABEL}", target.uid)]))
                .ok()
                .map(|(ok, out)| ok && out.contains("state = running"));
            (installed, running)
        }
        Manager::WindowsRun => {
            let installed = runner.run(&argv(&["reg", "query", RUN_KEY, "/v", RUN_VALUE])).map(|(ok, _)| ok).unwrap_or(false);
            (installed, None)
        }
    };
    ServiceState { installed, running: if installed { running } else { Some(false) }, kind, location }
}

/// A systemd `ExecStart` word: quoted, with `%`, `\` and `"` escaped.
fn systemd_quote(arg: &str) -> String {
    let escaped = arg.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%");
    format!("\"{escaped}\"")
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// What `manager`'s plan, install, status and uninstall need, for this
/// user: the host next to this program (or `host`).
pub fn here(host: Option<PathBuf>, data_dir: &Path) -> Result<(Plan, Target), String> {
    let manager = Manager::current().ok_or("This system has no service manager Orbit knows.")?;
    let host = host
        .or_else(crate::host::locate_binary)
        .ok_or_else(|| format!("The background host ({}) isn’t next to Orbit.", crate::host::BINARY))?;
    let host = std::fs::canonicalize(&host).unwrap_or(host);
    let target = Target::here(host, data_dir.to_owned()).ok_or("No home folder.")?;
    let plan = plan(manager, &target)?;
    Ok((plan, target))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// Records commands; answers from a script.
    #[derive(Default)]
    struct Fake {
        ran: RefCell<Vec<String>>,
        answer: Vec<(&'static str, bool, &'static str)>,
    }

    impl Runner for Fake {
        fn run(&self, argv: &[String]) -> io::Result<(bool, String)> {
            let line = argv.join(" ");
            self.ran.borrow_mut().push(line.clone());
            for (prefix, ok, out) in &self.answer {
                if line.starts_with(prefix) {
                    return Ok((*ok, (*out).to_owned()));
                }
            }
            Ok((true, String::new()))
        }
    }

    fn target(home: &Path) -> Target {
        Target {
            host: PathBuf::from("/opt/Orbit 100%/orbitd"),
            app: Some(PathBuf::from(r"C:\Program Files\Orbit\orbit-desktop.exe")),
            data_dir: PathBuf::from("/home/ana/.local/share/orbit"),
            home: home.to_owned(),
            config_home: None,
            uid: 501,
        }
    }

    #[test]
    fn systemd_writes_a_user_unit_and_enables_it() {
        let home = tempfile::tempdir().unwrap();
        let target = target(home.path());
        let plan = plan(Manager::Systemd, &target).unwrap();
        assert_eq!(plan.file.as_deref(), Some(home.path().join(".config/systemd/user/orbit-host.service").as_path()));
        assert!(plan.contents.contains("ExecStart=\"/opt/Orbit 100%%/orbitd\" \"--local\" \"--service\" \"--data\""), "{}", plan.contents);
        assert!(plan.contents.contains("Restart=always") && plan.contents.contains("WantedBy=default.target"));
        let fake = Fake { answer: vec![("systemctl --user is-active", false, "active\n")], ..Default::default() };
        let state = install(&plan, &target, &fake).unwrap();
        assert_eq!(fake.ran.borrow()[..2], ["systemctl --user daemon-reload", "systemctl --user enable --now orbit-host.service"]);
        assert!(state.installed);
        assert_eq!(state.running, Some(true));
        assert_eq!(std::fs::read_to_string(plan.file.as_ref().unwrap()).unwrap(), plan.contents);

        let fake = Fake { answer: vec![("systemctl --user is-active", false, "inactive\n")], ..Default::default() };
        let state = uninstall(&plan, &target, &fake).unwrap();
        assert!(!state.installed && state.running == Some(false));
        assert!(!plan.file.as_ref().unwrap().exists());
        assert_eq!(fake.ran.borrow()[0], "systemctl --user disable --now orbit-host.service");
        // Removing twice is fine.
        assert!(uninstall(&plan, &target, &Fake::default()).is_ok());
    }

    #[test]
    fn xdg_config_home_is_respected() {
        let home = tempfile::tempdir().unwrap();
        let target = Target { config_home: Some(home.path().join("cfg")), ..target(home.path()) };
        let plan = plan(Manager::Systemd, &target).unwrap();
        assert!(plan.file.unwrap().starts_with(home.path().join("cfg/systemd/user")));
    }

    #[test]
    fn launchd_writes_a_launch_agent_and_bootstraps_it() {
        let home = tempfile::tempdir().unwrap();
        let target = target(home.path());
        let plan = plan(Manager::Launchd, &target).unwrap();
        assert_eq!(plan.file.as_deref(), Some(home.path().join("Library/LaunchAgents/dev.orbit.host.plist").as_path()));
        assert!(plan.contents.contains("<string>/opt/Orbit 100%/orbitd</string>"));
        assert!(plan.contents.contains("<key>KeepAlive</key><true/>") && plan.contents.contains("<key>RunAtLoad</key><true/>"));
        let fake = Fake { answer: vec![("launchctl print", true, "state = running\n")], ..Default::default() };
        let state = install(&plan, &target, &fake).unwrap();
        let ran = fake.ran.borrow();
        assert_eq!(ran[0], "launchctl bootout gui/501/dev.orbit.host");
        assert_eq!(ran[1], format!("launchctl bootstrap gui/501 {}", plan.file.as_ref().unwrap().display()));
        assert!(state.installed && state.running == Some(true));
        drop(ran);
        let fake = Fake { answer: vec![("launchctl bootstrap", false, "Bootstrap failed: 5: Input/output error")], ..Default::default() };
        let err = install(&plan, &target, &fake).unwrap_err();
        assert!(err.contains("Input/output error"), "{err}");
        let state = uninstall(&plan, &target, &Fake { answer: vec![("launchctl print", false, "")], ..Default::default() }).unwrap();
        assert!(!state.installed);
    }

    #[test]
    fn windows_adds_a_sign_in_value_that_starts_the_host_through_the_app() {
        let home = tempfile::tempdir().unwrap();
        let target = target(home.path());
        let plan = plan(Manager::WindowsRun, &target).unwrap();
        assert_eq!(plan.contents, r#""C:\Program Files\Orbit\orbit-desktop.exe" "--start-host""#);
        assert!(plan.file.is_none());
        let fake = Fake::default();
        let state = install(&plan, &target, &fake).unwrap();
        let ran = fake.ran.borrow().clone();
        assert!(ran[0].starts_with(r"reg add HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v OrbitHost /t REG_SZ /d"), "{ran:?}");
        assert_eq!(ran[1], r"C:\Program Files\Orbit\orbit-desktop.exe --start-host", "started now too");
        assert!(state.installed);
        let fake = Fake::default();
        uninstall(&plan, &target, &fake).unwrap();
        assert!(fake.ran.borrow().iter().any(|l| l.starts_with(r"reg delete HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v OrbitHost")));
        // Without the app's program there is nothing to start the host.
        assert!(super::plan(Manager::WindowsRun, &Target { app: None, ..target }).is_err());
    }

    #[test]
    fn a_missing_tool_is_named() {
        struct Missing;
        impl Runner for Missing {
            fn run(&self, _: &[String]) -> io::Result<(bool, String)> {
                Err(io::Error::from(io::ErrorKind::NotFound))
            }
        }
        let home = tempfile::tempdir().unwrap();
        let target = target(home.path());
        let plan = plan(Manager::Systemd, &target).unwrap();
        assert!(install(&plan, &target, &Missing).unwrap_err().contains("`systemctl` isn’t on this system"));
    }
}
