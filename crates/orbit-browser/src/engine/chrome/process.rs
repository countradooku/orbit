//! The Chrome process behind every preview of this Orbit.
//!
//! One headless Chrome per Orbit process, started when the first page needs
//! it and stopped when the last page lets go of it. It never outlives Orbit:
//!
//! * dropping the last [`Browser`] kills its process group (the browser and
//!   its renderer, GPU and utility processes);
//! * on Linux the browser gets `SIGKILL` if the thread that started it ends
//!   (`PR_SET_PDEATHSIG`): pages are started from the UI thread, which lives
//!   as long as Orbit, so a crashed Orbit takes its browser with it;
//! * Chrome quits by itself when its end of the pipe closes, which the
//!   kernel does when Orbit's process ends however it ends.
//!
//! The browser runs with its own profile in Orbit's data folder (never the
//! user's Chrome profile), without extensions, sync, first-run prompts or
//! background networking, and talks only over the pipe: no debugging port.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use anyhow::{Context as _, Result};

use super::cdp::Connection;

/// A running browser: its process and the pipe to it.
pub(crate) struct Browser {
    connection: Connection,
    child: Mutex<Option<Child>>,
    /// The device scale factor Chrome renders and captures at.
    scale: f32,
}

impl Browser {
    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// The device scale factor frames come at (`--force-device-scale-factor`).
    pub(crate) fn scale(&self) -> f32 {
        self.scale
    }

    /// Starts `program` headless with its profile in `profile`, rendering at
    /// `scale` device pixels per CSS pixel. Returns at once: the browser
    /// answers its first command once it is up.
    #[cfg(unix)]
    pub(crate) fn launch(program: &Path, profile: &Path, scale: f32) -> Result<Arc<Self>> {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::process::CommandExt as _;

        std::fs::create_dir_all(profile).with_context(|| format!("creating {}", profile.display()))?;
        // Orbit writes commands into `to_chrome`, Chrome reads them as fd 3;
        // Chrome writes to fd 4, Orbit reads `from_chrome`.
        let (chrome_reads, to_chrome) = pipe()?;
        let (from_chrome, chrome_writes) = pipe()?;
        let (read_fd, write_fd) = (chrome_reads.as_raw_fd(), chrome_writes.as_raw_fd());

        let mut command = Command::new(program);
        command.args(arguments(profile, scale)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(target_os = "linux")]
        let parent = unsafe { libc::getpid() };
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(move || {
                // Its own process group, so the whole browser can be killed at once.
                libc::setpgid(0, 0);
                #[cfg(target_os = "linux")]
                {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // Orbit ended before the line above: don't run orphaned.
                    if libc::getppid() != parent {
                        libc::_exit(1);
                    }
                }
                // Move the pipe ends out of the way first, then onto 3 and 4
                // (dup2 clears close-on-exec on the copies).
                let read_high = libc::fcntl(read_fd, libc::F_DUPFD_CLOEXEC, 10);
                let write_high = libc::fcntl(write_fd, libc::F_DUPFD_CLOEXEC, 10);
                if read_high < 0
                    || write_high < 0
                    || libc::dup2(read_high, 3) < 0
                    || libc::dup2(write_high, 4) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().with_context(|| format!("starting {}", program.display()))?;
        // Chrome's ends now live in Chrome only: closing ours lets each side
        // see the other go away.
        drop(chrome_reads);
        drop(chrome_writes);

        let connection = Connection::new(std::fs::File::from(to_chrome));
        let reader = std::fs::File::from(from_chrome);
        let reading = connection.clone();
        std::thread::Builder::new()
            .name("orbit-chrome-pipe".into())
            .spawn(move || reading.read_from(reader))
            .context("starting the browser's reader")?;
        Ok(Arc::new(Self { connection, child: Mutex::new(Some(child)), scale }))
    }

    #[cfg(not(unix))]
    pub(crate) fn launch(_: &Path, _: &Path, _: f32) -> Result<Arc<Self>> {
        anyhow::bail!("the Chrome preview runs on Linux and macOS")
    }

    /// Stops the browser and every process it started.
    pub(crate) fn kill(&self) {
        let Some(mut child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        #[cfg(unix)]
        unsafe {
            // The group's id is the browser's own pid (`setpgid(0, 0)`).
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = child.kill();
        // Reaped off the caller's thread: it may be the UI thread.
        std::thread::Builder::new()
            .name("orbit-chrome-reap".into())
            .spawn(move || {
                let _ = child.wait();
            })
            .map(drop)
            .unwrap_or_default();
        self.connection.close();
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The command line: headless, piped, its own profile, nothing that phones
/// home or asks anything.
pub(crate) fn arguments(profile: &Path, scale: f32) -> Vec<String> {
    let mut args = vec![
        "--headless=new".to_owned(),
        "--remote-debugging-pipe".to_owned(),
        format!("--user-data-dir={}", profile.display()),
        format!("--force-device-scale-factor={scale}"),
        // No tab of its own: pages are created per preview.
        "--no-startup-window".to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-extensions".to_owned(),
        "--disable-component-extensions-with-background-pages".to_owned(),
        "--disable-default-apps".to_owned(),
        "--disable-sync".to_owned(),
        "--disable-background-networking".to_owned(),
        "--disable-component-update".to_owned(),
        "--disable-domain-reliability".to_owned(),
        "--disable-breakpad".to_owned(),
        "--no-pings".to_owned(),
        // Pages in a hidden preview keep their timers; Orbit releases them instead.
        "--disable-background-timer-throttling".to_owned(),
        "--disable-renderer-backgrounding".to_owned(),
    ];
    // Never ask for the login keyring or keychain.
    if cfg!(target_os = "macos") {
        args.push("--use-mock-keychain".to_owned());
    } else {
        args.push("--password-store=basic".to_owned());
    }
    args
}

#[cfg(unix)]
fn pipe() -> Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use std::os::fd::FromRawFd as _;
    let mut fds = [0; 2];
    // Close-on-exec, so no other child Orbit starts inherits the pipe.
    #[cfg(target_os = "linux")]
    let result = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    #[cfg(not(target_os = "linux"))]
    let result = unsafe {
        let result = libc::pipe(fds.as_mut_ptr());
        if result == 0 {
            libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
        }
        result
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error()).context("creating the browser's pipe");
    }
    Ok(unsafe { (std::os::fd::OwnedFd::from_raw_fd(fds[0]), std::os::fd::OwnedFd::from_raw_fd(fds[1])) })
}

/// What starting the shared browser needs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LaunchConfig {
    pub program: PathBuf,
    pub profile: PathBuf,
    pub scale: f32,
}

/// The browser this process shares between its previews, while any holds it.
fn shared_slot() -> &'static Mutex<Weak<Browser>> {
    static SHARED: OnceLock<Mutex<Weak<Browser>>> = OnceLock::new();
    SHARED.get_or_init(Mutex::default)
}

/// The running browser, or a new one started with `config`. A browser that
/// exited is replaced.
pub(crate) fn shared(config: &LaunchConfig) -> Result<Arc<Browser>> {
    let mut slot = shared_slot().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(browser) = slot.upgrade()
        && !browser.connection.is_closed()
    {
        return Ok(browser);
    }
    let browser = Browser::launch(&config.program, &config.profile, config.scale)?;
    *slot = Arc::downgrade(&browser);
    Ok(browser)
}

/// Stops the shared browser now, if one runs (Orbit is quitting).
pub(crate) fn shutdown() {
    let browser = shared_slot().lock().unwrap_or_else(|e| e.into_inner()).upgrade();
    if let Some(browser) = browser {
        browser.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_keeps_chrome_private_and_quiet() {
        let args = arguments(Path::new("/data/chrome-preview"), 2.);
        for flag in [
            "--headless=new",
            "--remote-debugging-pipe",
            "--user-data-dir=/data/chrome-preview",
            "--force-device-scale-factor=2",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag} is missing");
        }
        assert!(!args.iter().any(|a| a.starts_with("--remote-debugging-port")), "no debugging port");
        assert_eq!(arguments(Path::new("/p"), 1.5).iter().find(|a| a.starts_with("--force")).unwrap(), "--force-device-scale-factor=1.5");
    }
}
