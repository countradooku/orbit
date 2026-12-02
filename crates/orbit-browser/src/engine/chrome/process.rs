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
//!
//! **Device scale.** Headless Chrome renders a page at the scale of the
//! (virtual) screen its window is on; an emulated scale changes
//! `devicePixelRatio` but not the pixels a screencast sends. So the browser
//! starts with one screen per common scale (`--screen-info`), side by side,
//! and each page's window is moved to the screen of its Orbit window's
//! scale ([`Browser::screen_for`]), live, whenever that changes: no restart,
//! no reload. A scale without a screen of its own renders on the next
//! sharper one.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};

use super::cdp::Connection;

/// Scales every browser has a screen for: the steps Wayland, Windows and
/// macOS offer. Another scale (an X11 DPI) gets a screen when Chrome
/// starts in a window that has it.
const SCALES: [f32; 11] = [1., 1.25, 1.5, 1.75, 2., 2.25, 2.5, 2.75, 3., 3.5, 4.];
/// Each virtual screen's size in device pixels.
const SCREEN_SIZE: (i32, i32) = (3840, 2400);
/// How far apart the screens' left edges are in window coordinates (CSS
/// pixels): more than a screen is wide, so no window can overlap two.
const SCREEN_STRIDE: i32 = 5000;

/// One of the browser's virtual screens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Screen {
    /// Its left edge in window coordinates, which Chrome counts in CSS
    /// pixels: where [`super::target::Target::place`] puts a window.
    pub origin: i32,
    pub scale: f32,
}

impl Screen {
    /// Its left edge as `--screen-info` takes it, in device pixels.
    pub(crate) fn left(&self) -> i32 {
        (self.origin as f32 * self.scale).round() as i32
    }
}

/// The screens a browser starts with: [`SCALES`], and `scale` too when it
/// isn't one of them.
pub(crate) fn screens(scale: f32) -> Vec<Screen> {
    let mut scales = SCALES.to_vec();
    if scale.is_finite() && scale > 0. && !scales.iter().any(|s| same_scale(*s, scale)) {
        scales.push(scale);
        scales.sort_by(f32::total_cmp);
    }
    scales.into_iter().enumerate().map(|(i, scale)| Screen { origin: i as i32 * SCREEN_STRIDE, scale }).collect()
}

/// `--screen-info`: the screens, the first (scale 1) the primary one.
pub(crate) fn screen_info(screens: &[Screen]) -> String {
    let (width, height) = SCREEN_SIZE;
    let list: String =
        screens.iter().map(|s| format!("{{{},0 {width}x{height} devicePixelRatio={}}}", s.left(), s.scale)).collect();
    format!("--screen-info={list}")
}

/// The screen to render at `wanted`: one of that scale, else the next
/// sharper one (drawn a little smaller, never blurred), else the sharpest.
pub(crate) fn pick_screen(screens: &[Screen], wanted: f32) -> Screen {
    let fallback = Screen { origin: 0, scale: 1. };
    screens
        .iter()
        .find(|s| same_scale(s.scale, wanted))
        .or_else(|| screens.iter().filter(|s| s.scale > wanted).min_by(|a, b| a.scale.total_cmp(&b.scale)))
        .or_else(|| screens.iter().max_by(|a, b| a.scale.total_cmp(&b.scale)))
        .copied()
        .unwrap_or(fallback)
}

fn same_scale(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.005
}

/// How long a `window.open` is remembered, so the window Chrome makes for
/// it isn't reported a second time when it turns up without an opener.
const OPENED_FOR: Duration = Duration::from_secs(5);

/// A running browser: its process, the pipe to it, and which of its pages
/// are Orbit's.
pub(crate) struct Browser {
    connection: Connection,
    child: Mutex<Option<Child>>,
    pages: Mutex<Pages>,
    screens: Vec<Screen>,
    /// Where downloads are written while they run ([`super::downloads`]).
    staging: PathBuf,
    /// The profile folder it runs on.
    profile: PathBuf,
}

/// The pages Orbit made, and what the others are owed.
#[derive(Default)]
struct Pages {
    /// Previews' pages, by target id.
    own: HashSet<String>,
    /// Pages being made: their id isn't known yet.
    creating: usize,
    /// Pages no preview made (a middle-click, a link without an opener) that
    /// a preview took to route and close.
    claimed: HashSet<String>,
    /// The preview page the pointer last pressed in.
    last_pressed: Option<String>,
    /// Addresses `Page.windowOpen` reported lately.
    opened: VecDeque<(String, Instant)>,
}

impl Browser {
    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// The profile folder it runs on.
    pub(crate) fn profile(&self) -> &Path {
        &self.profile
    }

    /// The virtual screen a page rendered at `scale` goes on.
    pub(crate) fn screen_for(&self, scale: f32) -> Screen {
        pick_screen(&self.screens, scale)
    }

    pub(crate) fn staging_dir(&self) -> &Path {
        &self.staging
    }

    /// The screen new windows open on: the first.
    pub(crate) fn primary_screen(&self) -> Screen {
        self.screens.first().copied().unwrap_or(Screen { origin: 0, scale: 1. })
    }

    fn pages(&self) -> std::sync::MutexGuard<'_, Pages> {
        self.pages.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A preview's page is being made (until [`Self::adopt`] or
    /// [`Self::creation_failed`]).
    pub(crate) fn creating(&self) {
        self.pages().creating += 1;
    }

    pub(crate) fn creation_failed(&self) {
        let mut pages = self.pages();
        pages.creating = pages.creating.saturating_sub(1);
    }

    /// The page `id` was made for a preview.
    pub(crate) fn adopt(&self, id: &str) {
        let mut pages = self.pages();
        pages.creating = pages.creating.saturating_sub(1);
        pages.own.insert(id.to_owned());
    }

    /// The preview's page `id` closed.
    pub(crate) fn forget(&self, id: &str) {
        let mut pages = self.pages();
        pages.own.remove(id);
        if pages.last_pressed.as_deref() == Some(id) {
            pages.last_pressed = None;
        }
    }

    pub(crate) fn is_own(&self, id: &str) -> bool {
        self.pages().own.contains(id)
    }

    /// Whether a page that might still become a preview's is being made.
    pub(crate) fn is_creating(&self) -> bool {
        self.pages().creating > 0
    }

    /// The pointer pressed in the preview page `id`.
    pub(crate) fn pressed_in(&self, id: &str) {
        let mut pages = self.pages();
        if pages.last_pressed.as_deref() != Some(id) {
            pages.last_pressed = Some(id.to_owned());
        }
    }

    /// Whether the preview page `own` takes the page `stray` no preview
    /// made: the preview last pressed in does, or, when that one is gone or
    /// there is none, the first that asks.
    pub(crate) fn claim_stray(&self, stray: &str, own: &str) -> bool {
        let mut pages = self.pages();
        let pressed = pages.last_pressed.clone().filter(|p| pages.own.contains(p));
        let mine = pressed.as_deref().is_none_or(|p| p == own);
        mine && pages.claimed.insert(stray.to_owned())
    }

    /// The page `stray` was dealt with.
    pub(crate) fn release_stray(&self, stray: &str) {
        self.pages().claimed.remove(stray);
    }

    /// A preview's page asked for a new window at `url`.
    pub(crate) fn note_window_open(&self, url: &str) {
        let mut pages = self.pages();
        let now = Instant::now();
        pages.opened.retain(|(_, at)| now.duration_since(*at) < OPENED_FOR);
        pages.opened.push_back((url.to_owned(), now));
    }

    /// Whether a window Chrome made was reported already as a new window
    /// (and takes that report, so a second window to the same place is
    /// routed again): one to `url` lately. With `url` `None` (a popup whose
    /// opener is known, which Chrome reports right after its
    /// `Page.windowOpen`), the oldest.
    ///
    /// A page without an opener matches only its own address: a blocked
    /// popup is reported (`Page.windowOpen`) with no window to take the
    /// report, and a middle-click a moment later must not be taken for it.
    /// Such a page is known by the address it opens at, before any
    /// redirect.
    pub(crate) fn take_window_open(&self, url: Option<&str>) -> bool {
        let mut pages = self.pages();
        let now = Instant::now();
        pages.opened.retain(|(_, at)| now.duration_since(*at) < OPENED_FOR);
        let at = match url {
            Some(url) => pages.opened.iter().position(|(opened, _)| opened == url),
            None => Some(0),
        };
        at.and_then(|at| pages.opened.remove(at)).is_some()
    }

    /// Starts `program` headless with its profile in `profile`, with a
    /// screen for each common scale and for `scale`. Returns at once: the
    /// browser answers its first command once it is up.
    #[cfg(unix)]
    pub(crate) fn launch(program: &Path, profile: &Path, scale: f32) -> Result<Arc<Self>> {
        Self::start(program, profile, scale, false)
    }

    /// Starts `program` on `profile` with the system's keychain or keyring,
    /// to read a copy of a user's profile ([`super::cookies`]).
    #[cfg(unix)]
    pub(crate) fn launch_with_keychain(program: &Path, profile: &Path, scale: f32) -> Result<Arc<Self>> {
        Self::start(program, profile, scale, true)
    }

    #[cfg(unix)]
    fn start(program: &Path, profile: &Path, scale: f32, keychain: bool) -> Result<Arc<Self>> {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::process::CommandExt as _;

        std::fs::create_dir_all(profile).with_context(|| format!("creating {}", profile.display()))?;
        // What an earlier run left half downloaded goes.
        let staging = super::downloads::staging_dir(profile);
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).with_context(|| format!("creating {}", staging.display()))?;
        // Orbit writes commands into `to_chrome`, Chrome reads them as fd 3;
        // Chrome writes to fd 4, Orbit reads `from_chrome`.
        let (chrome_reads, to_chrome) = pipe()?;
        let (from_chrome, chrome_writes) = pipe()?;
        let (read_fd, write_fd) = (chrome_reads.as_raw_fd(), chrome_writes.as_raw_fd());

        let mut command = Command::new(program);
        let screens = screens(scale);
        let mut args = arguments(profile, &screens);
        if keychain {
            args.retain(|a| a != "--use-mock-keychain" && a != "--password-store=basic");
        }
        command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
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
        Ok(Arc::new(Self {
            connection,
            child: Mutex::new(Some(child)),
            pages: Mutex::default(),
            screens,
            staging,
            profile: profile.to_owned(),
        }))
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

/// The command line: headless, piped, its own profile, a screen per scale,
/// nothing that phones home or asks anything. No device scale of its own:
/// each page follows its window's.
pub(crate) fn arguments(profile: &Path, screens: &[Screen]) -> Vec<String> {
    let mut args = vec![
        "--headless=new".to_owned(),
        "--remote-debugging-pipe".to_owned(),
        format!("--user-data-dir={}", profile.display()),
        screen_info(screens),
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
    /// The scale of the window starting it, which gets a screen of its own
    /// if no common one has it.
    pub scale: f32,
}

/// A shared browser and the profile it runs on.
type SharedBrowser = (PathBuf, Weak<Browser>);

/// The browsers this process shares between its previews, one per profile
/// (a profile switched in Settings gets its own), while any page holds one.
fn shared_slot() -> &'static Mutex<Vec<SharedBrowser>> {
    static SHARED: OnceLock<Mutex<Vec<SharedBrowser>>> = OnceLock::new();
    SHARED.get_or_init(Mutex::default)
}

/// The running browser of `config`'s profile, or a new one started with
/// `config`. A browser that exited is replaced.
pub(crate) fn shared(config: &LaunchConfig) -> Result<Arc<Browser>> {
    let mut slot = shared_slot().lock().unwrap_or_else(|e| e.into_inner());
    slot.retain(|(_, browser)| browser.upgrade().is_some_and(|b| !b.connection.is_closed()));
    if let Some(browser) = slot.iter().find(|(profile, _)| *profile == config.profile).and_then(|(_, b)| b.upgrade()) {
        return Ok(browser);
    }
    let browser = Browser::launch(&config.program, &config.profile, config.scale)?;
    slot.push((config.profile.clone(), Arc::downgrade(&browser)));
    Ok(browser)
}

/// Stops the shared browsers now, if any runs (Orbit is quitting).
pub(crate) fn shutdown() {
    let browsers: Vec<Arc<Browser>> =
        shared_slot().lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(|(_, b)| b.upgrade()).collect();
    for browser in browsers {
        browser.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_keeps_chrome_private_and_quiet() {
        let args = arguments(Path::new("/data/chrome-preview"), &screens(1.));
        for flag in [
            "--headless=new",
            "--remote-debugging-pipe",
            "--user-data-dir=/data/chrome-preview",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag} is missing");
        }
        assert!(!args.iter().any(|a| a.starts_with("--remote-debugging-port")), "no debugging port");
        assert!(!args.iter().any(|a| a.starts_with("--force-device-scale-factor")), "each page has its window's scale");
        assert!(args.iter().any(|a| a.starts_with("--screen-info={0,0 3840x2400 devicePixelRatio=1}{6250,0 3840x2400 devicePixelRatio=1.25}")));
    }

    #[test]
    fn each_scale_has_a_screen_or_renders_on_the_next_sharper_one() {
        let common = screens(2.);
        assert_eq!(common.len(), SCALES.len(), "2 is a common scale");
        assert_eq!(pick_screen(&common, 2.), Screen { origin: 4 * SCREEN_STRIDE, scale: 2. });
        assert_eq!(pick_screen(&common, 1.).origin, 0);
        // An X11 DPI between steps: the next sharper screen.
        assert_eq!(pick_screen(&common, 1.1).scale, 1.25);
        assert_eq!(pick_screen(&common, 6.).scale, 4., "past the sharpest, the sharpest");
        // Started at that DPI: it gets a screen of its own, in order.
        let own = screens(1.1);
        assert_eq!(own.len(), SCALES.len() + 1);
        assert_eq!(pick_screen(&own, 1.1), Screen { origin: SCREEN_STRIDE, scale: 1.1 });
        // No two screens overlap, in either coordinate space.
        assert!(own.windows(2).all(|w| w[0].scale < w[1].scale && w[1].origin - w[0].origin == SCREEN_STRIDE));
        assert!(own.windows(2).all(|w| w[1].left() - w[0].left() > SCREEN_SIZE.0));
        assert!(own.iter().all(|s| (SCREEN_SIZE.0 as f32 / s.scale) < SCREEN_STRIDE as f32));
        assert!(screen_info(&own).contains("{5500,0 3840x2400 devicePixelRatio=1.1}"));
    }

    #[test]
    fn a_page_no_preview_made_goes_to_the_preview_last_pressed_in() {
        let pages = |own: &[&str], pressed: Option<&str>| Pages {
            own: own.iter().map(|s| (*s).to_owned()).collect(),
            last_pressed: pressed.map(str::to_owned),
            ..Default::default()
        };
        let browser =
            |p: Pages| Browser { connection: Connection::new(std::io::sink()), child: Mutex::new(None), pages: Mutex::new(p), profile: PathBuf::new(), screens: Vec::new(), staging: PathBuf::new() };
        let b = browser(pages(&["a", "b"], Some("b")));
        assert!(!b.claim_stray("x", "a"), "b was pressed in last");
        assert!(b.claim_stray("x", "b"));
        assert!(!b.claim_stray("x", "b"), "taken once");
        // Nobody pressed, or the one pressed in closed: the first to ask.
        let b = browser(pages(&["a", "b"], Some("gone")));
        assert!(b.claim_stray("y", "a") && !b.claim_stray("y", "b"));
        b.forget("a");
        assert!(!b.is_own("a"));
    }

    #[test]
    fn a_reported_window_open_is_not_reported_again() {
        let b = Browser { connection: Connection::new(std::io::sink()), child: Mutex::new(None), pages: Mutex::default(), profile: PathBuf::new(), screens: Vec::new(), staging: PathBuf::new() };
        b.note_window_open("https://example.com/");
        b.note_window_open("https://example.com/b");
        assert!(b.take_window_open(Some("https://example.com/b")));
        // A popup that was blocked left its report: a middle-click elsewhere
        // isn't it.
        assert!(!b.take_window_open(Some("https://example.com/elsewhere")));
        assert!(b.take_window_open(None), "a popup takes the oldest report");
        assert!(!b.take_window_open(Some("https://example.com/")), "each report once");
        assert!(!b.take_window_open(None));
        b.creating();
        assert!(b.is_creating());
        b.adopt("p1");
        assert!(!b.is_creating() && b.is_own("p1"));
    }
}
