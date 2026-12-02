//! One Orbit per data folder. A second launch hands its arguments to the
//! running Orbit, which comes to the front, and exits.
//!
//! The first launch takes `<data>/app.lock` (an OS file lock, released when
//! the process ends, even on a crash) and listens on a local endpoint:
//!
//! * macOS and Linux: a Unix socket, `<data>/orbit.sock` (only the user can
//!   reach it; a loopback TCP port when the path is too long for a socket);
//! * Windows: a loopback TCP port.
//!
//! `<data>/app.endpoint` names the endpoint, the running process and a random
//! token the second launch must present, so another local user or program
//! cannot drive the window. Messages are one JSON line each way.
//!
//! On Windows the second launch, which owns the foreground because the user
//! just started it, lets the running process take the foreground
//! (`AllowSetForegroundWindow`) before handing over.

use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use serde::{Deserialize, Serialize};

const LOCK_FILE: &str = "app.lock";
const ENDPOINT_FILE: &str = "app.endpoint";
#[cfg(unix)]
const SOCKET_FILE: &str = "orbit.sock";
const TIMEOUT: Duration = Duration::from_secs(3);

/// What a launch asks of the running Orbit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Launch {
    /// Arguments after the program name.
    pub args: Vec<String>,
    /// Where the launch ran, to resolve relative paths.
    pub cwd: String,
}

#[derive(Serialize, Deserialize)]
struct Message {
    token: String,
    launch: Launch,
}

/// This process owns the data folder.
pub struct Instance {
    _lock: File,
    endpoint_file: PathBuf,
    /// Launches handed over by later processes.
    pub launches: UnboundedReceiver<Launch>,
    /// Adds a launch of this process's own: macOS hands `orbit://` links to
    /// the running app (`on_open_urls`), not to a second process.
    sender: UnboundedSender<Launch>,
}

impl Instance {
    /// Queues `urls` (links the platform asked this app to open) like a
    /// launch with them as its arguments.
    pub fn url_opener(&self) -> impl FnMut(Vec<String>) + 'static {
        let sender = self.sender.clone();
        move |urls| {
            let _ = sender.unbounded_send(Launch { args: urls, cwd: String::new() });
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.endpoint_file);
    }
}

/// Removes this process's hand-off endpoint file on quit: the instance
/// itself lives in a window task that is not dropped when the app exits.
pub fn remove_endpoint_file(data_dir: &Path) {
    let _ = std::fs::remove_file(data_dir.join(ENDPOINT_FILE));
}

pub enum Claim {
    /// Run the app; hand-offs arrive on `launches`.
    Primary(Instance),
    /// Another Orbit took the launch; exit.
    Forwarded,
}

/// The launch of this process.
pub fn this_launch() -> Launch {
    Launch {
        args: std::env::args().skip(1).collect(),
        cwd: std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default(),
    }
}

/// Becomes the data folder's Orbit, or hands `launch` to the one running.
pub fn claim(data_dir: &Path, launch: &Launch) -> io::Result<Claim> {
    orbit_core::private_fs::create_dir_all(data_dir)?;
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(data_dir.join(LOCK_FILE))?;
    if lock.try_lock().is_err() {
        forward(data_dir, launch)?;
        return Ok(Claim::Forwarded);
    }
    let (tx, rx) = unbounded();
    let token = token();
    let endpoint = listen(data_dir, token.clone(), tx.clone())?;
    let endpoint_file = data_dir.join(ENDPOINT_FILE);
    let tmp = endpoint_file.with_extension("tmp");
    std::fs::write(&tmp, format!("{endpoint}\n{token}\n{}\n", std::process::id()))?;
    std::fs::rename(&tmp, &endpoint_file)?;
    Ok(Claim::Primary(Instance { _lock: lock, endpoint_file, launches: rx, sender: tx }))
}

/// 128 random bits from the standard library's per-process random keys.
fn token() -> String {
    let a = std::collections::hash_map::RandomState::new().build_hasher();
    let mut b = std::collections::hash_map::RandomState::new().build_hasher();
    b.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    format!("{:016x}{:016x}", a.finish(), b.finish())
}

/// Starts the listener thread; returns how to reach it (`tcp <addr>` or
/// `unix <path>`).
fn listen(data_dir: &Path, token: String, tx: UnboundedSender<Launch>) -> io::Result<String> {
    #[cfg(unix)]
    {
        let path = data_dir.join(SOCKET_FILE);
        // Socket paths are limited to about 100 bytes.
        if path.as_os_str().len() < 100 {
            let _ = std::fs::remove_file(&path);
            let listener = std::os::unix::net::UnixListener::bind(&path)?;
            let endpoint = format!("unix {}", path.display());
            spawn_accept(move || listener.accept().map(|(s, _)| s), token, tx);
            return Ok(endpoint);
        }
    }
    let _ = data_dir;
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let endpoint = format!("tcp {}", listener.local_addr()?);
    spawn_accept(move || listener.accept().map(|(s, _)| s), token, tx);
    Ok(endpoint)
}

trait Stream: io::Read + io::Write + Send + 'static {
    fn set_timeouts(&self, timeout: Duration);
}

impl Stream for std::net::TcpStream {
    fn set_timeouts(&self, timeout: Duration) {
        let _ = self.set_read_timeout(Some(timeout));
        let _ = self.set_write_timeout(Some(timeout));
    }
}

#[cfg(unix)]
impl Stream for std::os::unix::net::UnixStream {
    fn set_timeouts(&self, timeout: Duration) {
        let _ = self.set_read_timeout(Some(timeout));
        let _ = self.set_write_timeout(Some(timeout));
    }
}

fn spawn_accept<S: Stream>(mut accept: impl FnMut() -> io::Result<S> + Send + 'static, token: String, tx: UnboundedSender<Launch>) {
    std::thread::Builder::new()
        .name("orbit-instance".into())
        .spawn(move || {
            while let Ok(stream) = accept() {
                if let Some(launch) = serve(stream, &token)
                    && tx.unbounded_send(launch).is_err()
                {
                    break;
                }
            }
        })
        .expect("spawn the instance listener");
}

/// Reads one hand-off, checks its token, and acknowledges it.
fn serve<S: Stream>(stream: S, token: &str) -> Option<Launch> {
    stream.set_timeouts(TIMEOUT);
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.by_ref().take(256 * 1024).read_line(&mut line).ok()?;
    let message: Message = sonic_rs::from_str(line.trim()).ok()?;
    let ok = message.token == token;
    let _ = reader.get_mut().write_all(if ok { b"ok\n" } else { b"denied\n" });
    ok.then_some(message.launch)
}

use std::io::Read as _;

/// Hands `launch` to the running Orbit.
fn forward(data_dir: &Path, launch: &Launch) -> io::Result<()> {
    // The running Orbit may still be writing its endpoint (two launches at
    // once): give it a moment.
    let started = std::time::Instant::now();
    let text = loop {
        match std::fs::read_to_string(data_dir.join(ENDPOINT_FILE)) {
            Ok(text) if text.lines().count() >= 3 => break text,
            _ if started.elapsed() > TIMEOUT => {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "Orbit is running but has not opened its endpoint"));
            }
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let mut lines = text.lines();
    let endpoint = lines.next().unwrap_or_default().to_owned();
    let token = lines.next().unwrap_or_default().to_owned();
    let pid: u32 = lines.next().and_then(|p| p.trim().parse().ok()).unwrap_or(0);
    allow_foreground(pid);
    let message = sonic_rs::to_string(&Message { token, launch: launch.clone() }).map_err(io::Error::other)?;
    let reply = match endpoint.split_once(' ') {
        Some(("tcp", addr)) => {
            let addr: std::net::SocketAddr = addr.parse().map_err(io::Error::other)?;
            exchange(std::net::TcpStream::connect_timeout(&addr, TIMEOUT)?, &message)?
        }
        #[cfg(unix)]
        Some(("unix", path)) => exchange(std::os::unix::net::UnixStream::connect(path)?, &message)?,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown endpoint")),
    };
    match reply.trim() {
        "ok" => Ok(()),
        other => Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("the running Orbit answered “{other}”"))),
    }
}

fn exchange<S: Stream>(mut stream: S, message: &str) -> io::Result<String> {
    stream.set_timeouts(TIMEOUT);
    stream.write_all(message.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    Ok(reply)
}

#[cfg(windows)]
fn allow_foreground(pid: u32) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(process_id: u32) -> i32;
    }
    if pid != 0 {
        // SAFETY: a plain Win32 call with a process id; failure is harmless.
        unsafe { AllowSetForegroundWindow(pid) };
    }
}

#[cfg(not(windows))]
fn allow_foreground(_: u32) {}

/// Un-minimizes the window before it is brought to the front. GPUI's
/// activation focuses a window but leaves a minimized one in the taskbar on
/// Windows; macOS and Linux window managers restore on activation.
#[cfg(windows)]
pub fn restore_window(window: &gpui_kit::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsIconic(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, command: i32) -> i32;
    }
    const SW_RESTORE: i32 = 9;
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    if let RawWindowHandle::Win32(handle) = handle.as_raw() {
        let hwnd = handle.hwnd.get();
        // SAFETY: the handle is this process's live top-level window.
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn restore_window(_: &gpui_kit::Window) {}

/// What a launch asks for, once its arguments are read.
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    /// Open a thread: `orbit://thread/<id>` or `--thread <id>`.
    Thread(String),
    /// Add (or select) a project folder: `orbit <folder>`.
    Folder(PathBuf),
    /// Pair with a shared computer: `orbit://pair?host=…&code=…` (the link
    /// Settings › Hosts › Share shows).
    Pair { url: String, code: String },
    /// Start a thread with a prompt filled in (never sent):
    /// `orbit://new?prompt=…`, see [`PromptLink`]. An unreadable link says
    /// why.
    NewThread(Result<PromptLink, &'static str>),
    /// Fill a thread's composer (never sent): `orbit://thread/<id>?prompt=…`.
    /// Asks before replacing a draft already there.
    ThreadPrompt { thread: String, prompt: Result<CleanPrompt, &'static str> },
    /// Capture the window in front into the open thread's draft:
    /// `orbit://snapshot` (a desktop shortcut runs it on Linux).
    Snapshot,
    /// A web page or an HTML file the system handed Orbit as the default
    /// browser: it opens in the preview.
    OpenUrl(orbit_browser::Url),
}

/// A link's prompt with what a person can't see taken out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CleanPrompt {
    pub text: String,
    /// Invisible characters were taken out: the reader is told.
    pub had_hidden: bool,
}

/// Takes invisible characters out of a link's prompt and refuses one too
/// long, or with nothing readable left.
pub fn clean_prompt(raw: &str) -> Result<CleanPrompt, &'static str> {
    if raw.chars().count() > PROMPT_LINK_MAX {
        return Err("This prompt is too long to open from a link.");
    }
    let visible: String = raw.chars().filter(|c| !is_invisible(*c)).collect();
    let had_hidden = visible.len() != raw.len();
    if !visible.chars().any(|c| !c.is_whitespace() && !c.is_control()) {
        return Err("This link’s prompt has nothing readable in it, so Orbit didn’t open it.");
    }
    Ok(CleanPrompt { text: visible, had_hidden })
}

/// `owner/name` from what a link's `repo=` holds: `owner/name`, or the
/// repository's web or clone address.
pub fn repo_slug(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches('/');
    let path = match orbit_browser::Url::parse(text) {
        Ok(url) if url.host_str().is_some() => url.path().trim_matches('/').to_owned(),
        _ => text.strip_prefix("git@").and_then(|t| t.split_once(':')).map_or(text, |(_, p)| p).to_owned(),
    };
    let path = path.strip_suffix(".git").unwrap_or(&path);
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let (owner, name) = (parts.next()?, parts.next()?);
    let valid = |s: &str| s.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c));
    (valid(owner) && valid(name)).then(|| format!("{owner}/{name}"))
}

/// The repository and number a link's `pr=` names: `owner/name/123`, or
/// the pull request's address (`https://github.com/owner/name/pull/123`).
pub fn pull_request_ref(text: &str) -> Option<(String, u64)> {
    let text = text.trim().trim_end_matches('/');
    let path = match orbit_browser::Url::parse(text) {
        Ok(url) if url.host_str().is_some() => url.path().trim_matches('/').to_owned(),
        _ => text.to_owned(),
    };
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let (repo, number) = match parts.as_slice() {
        [owner, name, number] => (format!("{owner}/{name}"), number),
        [owner, name, "pull" | "pulls" | "merge_requests", number, ..] => (format!("{owner}/{name}"), number),
        _ => return None,
    };
    let number = number.trim_start_matches('#').parse().ok().filter(|n| *n > 0)?;
    Some((repo_slug(&repo)?, number))
}

/// The longest prompt a link opens.
pub const PROMPT_LINK_MAX: usize = 16_000;

/// A prompt to start a thread with, as a link someone can share:
/// `orbit://new?prompt=…`, optionally with `project=` (a project's name or
/// folder), `repo=` (a hosted repository, `owner/name`, for the project
/// that is a clone of it), `agent=` (also `provider=`: a provider instance,
/// `claude`, `codex`…), `model=` and `pr=` (a pull request, `owner/name/12`
/// or its address: its thread, or a new one on its branch). Opening it fills
/// the composer and picks the project and model when this Orbit has them; it
/// never sends. With `pr=` the prompt may be left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PromptLink {
    pub prompt: String,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    /// The link's prompt had invisible characters (zero-width spaces,
    /// direction marks, tags), which were taken out: the reader is told.
    pub had_hidden: bool,
    /// `owner/name` of the repository the project should be a clone of.
    pub repo: Option<String>,
    /// The pull request: its repository (`owner/name`) and number.
    pub pr: Option<(String, u64)>,
}

impl PromptLink {
    /// The link, its values percent-encoded.
    pub fn to_url(&self) -> String {
        let mut url = orbit_browser::Url::parse("orbit://new").expect("a valid base");
        {
            let mut query = url.query_pairs_mut();
            for (key, value) in
                [("project", &self.project), ("repo", &self.repo), ("agent", &self.agent), ("model", &self.model)]
            {
                if let Some(value) = value.as_deref().filter(|v| !v.is_empty()) {
                    query.append_pair(key, value);
                }
            }
            if let Some((repo, number)) = &self.pr {
                query.append_pair("pr", &format!("{repo}/{number}"));
            }
            if !self.prompt.is_empty() || self.pr.is_none() {
                query.append_pair("prompt", &self.prompt);
            }
        }
        url.to_string()
    }

    /// Reads `orbit://new?…`; `None` when `text` is not such a link.
    pub fn parse(text: &str) -> Option<Result<PromptLink, &'static str>> {
        let url = orbit_browser::Url::parse(text.trim()).ok()?;
        if url.scheme() != "orbit" || url.host_str() != Some("new") {
            return None;
        }
        let value = |key: &str| url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.trim().to_owned()).filter(|v| !v.is_empty());
        let pr = match value("pr") {
            Some(text) => match pull_request_ref(&text) {
                Some(pr) => Some(pr),
                None => return Some(Err("This link’s pull request isn’t one Orbit can read (owner/name/123, or its address).")),
            },
            None => None,
        };
        let repo = match value("repo") {
            Some(text) => match repo_slug(&text) {
                Some(repo) => Some(repo),
                None => return Some(Err("This link’s repository isn’t one Orbit can read (owner/name, or its address).")),
            },
            None => None,
        };
        let raw = url.query_pairs().find(|(k, _)| k == "prompt").map(|(_, v)| v.into_owned());
        // What a person can't see before sending is taken out.
        let (prompt, had_hidden) = match (raw, &pr) {
            (Some(raw), _) if !raw.trim().is_empty() || pr.is_none() => match clean_prompt(&raw) {
                Ok(clean) => (clean.text, clean.had_hidden),
                Err(why) => return Some(Err(why)),
            },
            (_, Some(_)) => (String::new(), false),
            (_, None) => return Some(Err("This link has no prompt.")),
        };
        let agent = value("agent").or_else(|| value("provider"));
        Some(Ok(PromptLink { prompt, project: value("project"), agent, model: value("model"), had_hidden, repo, pr }))
    }
}

/// Characters that take no room: zero-width spaces and joiners, direction
/// marks, the byte-order mark, tags.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
}

/// A web page (`http`, `https`) or a local HTML file (`file:`) handed to the
/// default browser.
fn web_page(arg: &str) -> Option<orbit_browser::Url> {
    let url = orbit_browser::Url::parse(arg).ok()?;
    match url.scheme() {
        "http" | "https" => Some(url),
        "file" if url.path().ends_with(".html") || url.path().ends_with(".htm") => Some(url),
        _ => None,
    }
}

/// Reads a launch's arguments. Unknown flags are ignored.
pub fn intents(launch: &Launch) -> Vec<Intent> {
    let mut out = Vec::new();
    let mut args = launch.args.iter();
    while let Some(arg) = args.next() {
        if let Some((url, code)) = crate::hosts::share::parse_pair_link(arg) {
            out.push(Intent::Pair { url, code });
        } else if let Some(link) = PromptLink::parse(arg) {
            out.push(Intent::NewThread(link));
        } else if arg.trim_end_matches('/') == "orbit://snapshot" {
            out.push(Intent::Snapshot);
        } else if let Some(url) = web_page(arg) {
            out.push(Intent::OpenUrl(url));
        } else if let Some(rest) = arg.strip_prefix("orbit://thread/") {
            match rest.split_once('?') {
                Some((thread, query)) => {
                    let thread = thread.trim_end_matches('/').to_owned();
                    let prompt = orbit_browser::Url::parse(&format!("orbit://x/?{query}"))
                        .ok()
                        .and_then(|u| u.query_pairs().find(|(k, _)| k == "prompt").map(|(_, v)| v.into_owned()));
                    match prompt {
                        Some(raw) => out.push(Intent::ThreadPrompt { thread, prompt: clean_prompt(&raw) }),
                        None => out.push(Intent::Thread(thread)),
                    }
                }
                None => out.push(Intent::Thread(rest.trim_end_matches('/').to_owned())),
            }
        } else if arg == "--thread" {
            if let Some(id) = args.next() {
                out.push(Intent::Thread(id.clone()));
            }
        } else if !arg.starts_with('-') {
            let path = Path::new(arg);
            let path = if path.is_absolute() { path.to_path_buf() } else { Path::new(&launch.cwd).join(path) };
            if path.is_dir() {
                out.push(Intent::Folder(path));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_launch_reaches_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let launch = Launch { args: vec!["--thread".into(), "thr_1".into()], cwd: "/tmp".into() };
        let Claim::Primary(mut first) = claim(dir.path(), &Launch::default()).unwrap() else {
            panic!("the first launch owns the folder")
        };
        assert!(matches!(claim(dir.path(), &launch).unwrap(), Claim::Forwarded));
        let got = futures::executor::block_on(futures::StreamExt::next(&mut first.launches)).unwrap();
        assert_eq!(got, launch);

        // A wrong token is refused.
        let text = std::fs::read_to_string(dir.path().join(ENDPOINT_FILE)).unwrap();
        let bad = text.replacen(text.lines().nth(1).unwrap(), "0000", 1);
        std::fs::write(dir.path().join(ENDPOINT_FILE), bad).unwrap();
        assert!(forward(dir.path(), &launch).is_err());

        // Once the first is gone, the folder is free again.
        drop(first);
        assert!(matches!(claim(dir.path(), &Launch::default()).unwrap(), Claim::Primary(_)));
    }

    #[test]
    fn links_the_platform_opens_arrive_as_launches() {
        let dir = tempfile::tempdir().unwrap();
        let Claim::Primary(mut instance) = claim(dir.path(), &Launch::default()).unwrap() else { panic!() };
        let mut open = instance.url_opener();
        open(vec!["orbit://thread/thr_4".into()]);
        let got = futures::executor::block_on(futures::StreamExt::next(&mut instance.launches)).unwrap();
        assert_eq!(intents(&got), vec![Intent::Thread("thr_4".into())]);
    }

    #[test]
    fn arguments_become_intents() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("repo")).unwrap();
        let launch = Launch {
            args: vec!["repo".into(), "orbit://thread/thr_9/".into(), "--verbose".into(), "missing".into()],
            cwd: dir.path().display().to_string(),
        };
        assert_eq!(intents(&launch), vec![Intent::Folder(dir.path().join("repo")), Intent::Thread("thr_9".into())]);
        let link = crate::hosts::share::pair_link("ws://10.0.0.2:7840/", "ABCD-EFGH", "");
        let launch = Launch { args: vec![link], cwd: String::new() };
        assert_eq!(intents(&launch), vec![Intent::Pair { url: "ws://10.0.0.2:7840/".into(), code: "ABCD-EFGH".into() }]);
        // SnapShot's link, and pages handed over by the system as the default browser.
        let launch = Launch {
            args: vec!["orbit://snapshot".into(), "https://example.com/a".into(), "file:///tmp/x.html".into(), "file:///tmp/x.png".into()],
            cwd: String::new(),
        };
        let url = |s: &str| orbit_browser::Url::parse(s).unwrap();
        assert_eq!(
            intents(&launch),
            vec![Intent::Snapshot, Intent::OpenUrl(url("https://example.com/a")), Intent::OpenUrl(url("file:///tmp/x.html"))]
        );
    }

    #[test]
    fn links_carry_repositories_pull_requests_and_thread_prompts() {
        assert_eq!(repo_slug("pingdotgg/t3code").as_deref(), Some("pingdotgg/t3code"));
        assert_eq!(repo_slug("https://github.com/pingdotgg/t3code.git").as_deref(), Some("pingdotgg/t3code"));
        assert_eq!(repo_slug("git@github.com:o/r.git").as_deref(), Some("o/r"));
        assert_eq!(repo_slug("nope"), None);
        assert_eq!(pull_request_ref("o/r/123"), Some(("o/r".into(), 123)));
        assert_eq!(pull_request_ref("https://github.com/o/r/pull/7/files"), Some(("o/r".into(), 7)));
        assert_eq!(pull_request_ref("o/r/x"), None);
        // A pull request link needs no prompt; `provider=` names the agent.
        let link = PromptLink::parse("orbit://new?pr=o/r/12&provider=codex").unwrap().unwrap();
        assert_eq!((link.pr.clone(), link.agent.as_deref(), link.prompt.as_str()), (Some(("o/r".into(), 12)), Some("codex"), ""));
        assert_eq!(PromptLink::parse(&link.to_url()), Some(Ok(link)));
        let with_repo = PromptLink { prompt: "Go".into(), repo: Some("o/r".into()), ..Default::default() };
        assert_eq!(with_repo.to_url(), "orbit://new?repo=o%2Fr&prompt=Go");
        assert!(matches!(PromptLink::parse("orbit://new?repo=%20&prompt=x"), Some(Ok(_))), "an empty value is no value");
        assert!(matches!(PromptLink::parse("orbit://new?pr=garbage&prompt=x"), Some(Err(_))));
        // A thread link with a prompt fills that thread's composer.
        let launch = Launch { args: vec!["orbit://thread/thr_3?prompt=Look%20again".into()], cwd: String::new() };
        assert_eq!(
            intents(&launch),
            vec![Intent::ThreadPrompt { thread: "thr_3".into(), prompt: Ok(CleanPrompt { text: "Look again".into(), had_hidden: false }) }]
        );
        let launch = Launch { args: vec!["orbit://thread/thr_3/?other=1".into()], cwd: String::new() };
        assert_eq!(intents(&launch), vec![Intent::Thread("thr_3".into())]);
    }

    #[test]
    fn prompt_links_round_trip_and_refuse_what_cant_be_read() {
        let link = PromptLink {
            prompt: "Fix the login redirect & add a test\nthen run `cargo test` — 100%".into(),
            project: Some("storefront web".into()),
            agent: Some("claude".into()),
            model: Some("opus".into()),
            ..Default::default()
        };
        let url = link.to_url();
        assert!(url.starts_with("orbit://new?project=storefront+web&agent=claude&model=opus&prompt="), "{url}");
        assert_eq!(PromptLink::parse(&url), Some(Ok(link)));
        let plain = PromptLink { prompt: "Hello".into(), ..Default::default() };
        assert_eq!(plain.to_url(), "orbit://new?prompt=Hello");
        let launch = Launch { args: vec![plain.to_url()], cwd: String::new() };
        assert_eq!(intents(&launch), vec![Intent::NewThread(Ok(plain))]);
        // Not a prompt link, or one that can't be opened.
        assert_eq!(PromptLink::parse("orbit://thread/thr_1"), None);
        assert_eq!(PromptLink::parse("https://new?prompt=x"), None);
        assert!(matches!(PromptLink::parse("orbit://new?project=x"), Some(Err(_))));
        assert!(matches!(PromptLink::parse("orbit://new?prompt=%E2%80%8B%E2%80%8B%20"), Some(Err(_))), "only invisible characters");
        // Hidden characters are taken out, and said so.
        let hidden = PromptLink::parse("orbit://new?prompt=ru%E2%80%8Bn%20it%F3%A0%80%81").unwrap().unwrap();
        assert_eq!((hidden.prompt.as_str(), hidden.had_hidden), ("run it", true));
        let long = PromptLink { prompt: "a".repeat(PROMPT_LINK_MAX + 1), ..Default::default() };
        assert!(matches!(PromptLink::parse(&long.to_url()), Some(Err(_))));
    }
}
