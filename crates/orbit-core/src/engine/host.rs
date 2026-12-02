//! The background host, engine side: what keeps the host busy, and
//! interactive terminals that outlive the app.
//!
//! * **Activity.** [`HostActivity`] says what would stop if the host exited:
//!   running turns, terminals whose shell runs a command, an automation
//!   due soon. `orbitd --local` asks for it to decide when to exit.
//! * **Re-attach.** Every interactive terminal (opened for a screen, not a
//!   CLI command) is a session here; a thread may have several (splits and
//!   tabs, [`HostCommand::NewTerminal`]). A screen that comes back, after
//!   the app restarted or after its thread view was dropped, attaches to
//!   its thread's terminal (or to one by id, [`HostCommand::ReattachTerminal`])
//!   and replays the scrollback ring (`terminal::Scrollback`, kept by `engine/cli.rs` for
//!   every terminal). Output after the reply is held until the screen says
//!   it drew the scrollback, so nothing is lost or drawn twice.
//! * **Sleep.** A terminal with no input or output for [`SLEEP_AFTER`],
//!   whose shell runs nothing, with no agent in it and whose thread is not
//!   working, is put to sleep: its shell stops (no process, no PTY), its
//!   scrollback stays. Input, focus or an attach wakes it with a fresh shell
//!   in the same folder under the same id.
//!
//! * **Saved scrollback.** Each session's scrollback (its last
//!   [`SAVE_LINES`] lines, at most [`SAVE_BYTES`]) and where it ran are
//!   saved under `<data>/terminals/` every [`SAVE_EVERY`] while it changes
//!   and when the engine shuts down. After a restart the sessions come back
//!   asleep with their scrollback; focusing one starts a fresh shell in the
//!   same folder below it.
//! * **Tab labels.** The program in each awake terminal's foreground is
//!   looked up every [`PROCESS_EVERY`] and reported when it changes
//!   ([`Event::TerminalProcess`]).
//! * **Shell override.** Interactive terminals start the shell
//!   [`HostCommand::TerminalShell`] set (`<data>/terminal.json`), or the
//!   one in `ORBIT_TERMINAL_SHELL`, instead of the user's default.
//!
//! Nothing here runs unless terminals exist: the tick returns at once when
//! there are no sessions, and checks for sleep every [`SLEEP_CHECK`].

use std::collections::HashMap;
use std::time::{Duration, Instant};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Orchestrator};
use crate::terminal::TermSize;

/// An idle interactive terminal is put to sleep after this long (override
/// with `ORBIT_TERMINAL_SLEEP_SECS`; 0 turns sleep off).
pub const SLEEP_AFTER: Duration = Duration::from_secs(30 * 60);
const SLEEP_CHECK: Duration = Duration::from_secs(30);
/// Output held for an attaching screen is sent after this long even if the
/// screen never says it is ready (it went away).
const HOLD_LIMIT: Duration = Duration::from_secs(5);
/// Written into a woken terminal: the old shell's state (its variables, its
/// folder) did not survive.
const WOKE: &[u8] = b"\r\n\x1b[2m\xe2\x94\x80\xe2\x94\x80 Woke from sleep: a new shell in the same folder \xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n";
/// Written into a terminal restored after a restart, below the saved
/// scrollback.
const RESTORED: &[u8] = b"\r\n\x1b[2m\xe2\x94\x80\xe2\x94\x80 Restored after Orbit restarted: a new shell in the same folder \xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n";
/// How much of a terminal's scrollback is saved to disk.
pub const SAVE_LINES: usize = 5_000;
pub const SAVE_BYTES: usize = 8 * 1024 * 1024;
/// How often changed scrollback is saved.
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// How often the foreground programs are looked up.
const PROCESS_EVERY: Duration = Duration::from_secs(1);
/// Where the shell override is kept, in the data folder.
const SHELL_FILE: &str = "terminal.json";
/// Where saved terminals are kept, in the data folder.
const SAVED_DIR: &str = "terminals";

pub(crate) struct HostState {
    sessions: HashMap<TermId, Session>,
    next_check: Instant,
    sleep_after: Option<Duration>,
    started_ms: u64,
    /// The shell override, read from `terminal.json` on first use; empty
    /// is the user's default.
    shell: Option<String>,
    /// The foreground program last reported per terminal.
    process: HashMap<TermId, String>,
    next_process: Instant,
    /// Each session's output total when its scrollback was last saved.
    saved: HashMap<TermId, u64>,
    next_save: Instant,
    /// The engine is stopping: shells killed now keep their saved scrollback.
    stopping: bool,
}

impl Default for HostState {
    fn default() -> Self {
        let sleep_after = match std::env::var("ORBIT_TERMINAL_SLEEP_SECS").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
            Some(0) => None,
            Some(secs) => Some(Duration::from_secs(secs)),
            None => Some(SLEEP_AFTER),
        };
        let check = sleep_after.map_or(SLEEP_CHECK, |s| s.min(SLEEP_CHECK));
        let now = Instant::now();
        Self {
            sessions: HashMap::new(),
            next_check: now + check,
            sleep_after,
            started_ms: now_ms(),
            shell: None,
            process: HashMap::new(),
            next_process: now,
            saved: HashMap::new(),
            next_save: now + SAVE_EVERY,
            stopping: false,
        }
    }
}

struct Session {
    cwd: String,
    last_io: Instant,
    state: Sleep,
    /// Output held for an attaching screen: the terminal's total output
    /// when the reply was sent, and when.
    held: Option<(u64, Instant)>,
    /// Brought back from disk after a restart (its shell is a new one).
    restored: bool,
}

enum Sleep {
    Awake,
    /// The shell was stopped and its exit has not arrived yet. A wake (and
    /// input typed meanwhile) waits for it.
    Stopping { thread: Option<ThreadId>, size: TermSize, wake: Option<TermSize>, input: Vec<u8> },
    Asleep { thread: Option<ThreadId>, size: TermSize },
}

/// A folder anywhere on this computer ([`HostCommand::ListDir`]): `""` and
/// `~` are the home folder, `~/x` is under it. Blocking (one `read_dir`).
pub(crate) fn list_host_dir(path: &str) -> Result<DirListing, String> {
    let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/"));
    let trimmed = path.trim();
    let target = match trimmed {
        "" | "~" => home.clone(),
        _ => match trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
            Some(rest) => home.join(rest),
            None => std::path::PathBuf::from(trimmed),
        },
    };
    if !target.is_absolute() {
        return Err(format!("“{trimmed}” is not a full path."));
    }
    let dir = super::orchestrator::dunce_canonical(&target).map_err(|e| format!("Couldn’t open “{}”: {e}", target.display()))?;
    if !dir.is_dir() {
        return Err(format!("“{}” is not a folder.", dir.display()));
    }
    let read = std::fs::read_dir(&dir).map_err(|e| format!("Couldn’t read “{}”: {e}", dir.display()))?;
    let mut entries = Vec::new();
    for entry in read.flatten() {
        if entries.len() >= MAX_DIR_ENTRIES {
            break;
        }
        let Ok(kind) = entry.file_type() else { continue };
        // A link to a folder opens as one.
        let is_dir = kind.is_dir() || (kind.is_symlink() && entry.path().is_dir());
        let size = if is_dir { 0 } else { entry.metadata().map(|m| m.len()).unwrap_or(0) };
        entries.push(DirEntry { name: entry.file_name().to_string_lossy().into_owned(), is_dir, size, ignored: false });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| super::workspaces::fs::natural_cmp(&a.name, &b.name)));
    Ok(DirListing {
        path: dir.display().to_string(),
        parent: dir.parent().map(|p| p.display().to_string()),
        home: home.display().to_string(),
        os: std::env::consts::OS.to_owned(),
        repo: dir.join(".git").exists(),
        entries,
    })
}

/// [`HostCommand::Servers`]. Blocking: files and short commands.
pub(crate) fn list_servers(owners: &crate::ports::Owners) -> CommandResult {
    crate::ports::scan(owners)
        .map(|servers| Reply::Host(HostReply::Servers(servers)))
        .map_err(|e| format!("Couldn’t list the local servers: {e}"))
}

/// [`HostCommand::Devices`]. Blocking: short commands (simctl, adb, idb).
pub(crate) fn devices_command(command: DeviceCommand) -> CommandResult {
    let reply = match command {
        DeviceCommand::List => DeviceReply::List(crate::devices::list()),
        DeviceCommand::Screen { device } => {
            let (png, width, height) = crate::devices::screenshot(&device)?;
            DeviceReply::Screen { png, width, height }
        }
        DeviceCommand::Input { device, input } => return crate::devices::send(&device, &input).map(|()| Reply::Done),
    };
    Ok(Reply::Host(HostReply::Devices(reply)))
}

/// [`HostCommand::StopServer`]. Blocking.
pub(crate) fn stop_server(port: u16, pid: u32, owners: &crate::ports::Owners) -> CommandResult {
    crate::ports::stop(port, pid, owners).map(|_| Reply::Done)
}

impl Orchestrator {
    fn linked_reply(&self) -> Reply {
        let list = super::agent_tools::read_linked(self.store.dir())
            .into_iter()
            .map(|m| LinkedMachine { name: m.name, address: m.address, linked_ms: m.linked_ms })
            .collect();
        Reply::Host(HostReply::Linked(list))
    }

    pub(crate) fn host_command(&mut self, command: HostCommand) -> CommandResult {
        match command {
            HostCommand::Activity => Ok(Reply::Host(HostReply::Activity(self.host_activity()))),
            // The host process handles these; in-process there is nothing
            // to keep alive.
            HostCommand::AttachUi | HostCommand::Hold { .. } => Ok(Reply::Done),
            HostCommand::Restart { .. } => Err("Orbit runs in this process: there is no background host to restart.".into()),
            HostCommand::AttachTerminal { thread, cwd, cols, rows, wake } => {
                self.attach_terminal(thread, &cwd, TermSize::new(cols.max(2), rows.max(1)), wake)
            }
            HostCommand::TerminalReady { term } => {
                self.release_held(term);
                Ok(Reply::Done)
            }
            HostCommand::WakeTerminal { term } => {
                let size = self.stored_size(term).unwrap_or_default();
                self.wake_terminal(term, size).map(|()| Reply::Done)
            }
            HostCommand::SleepTerminal { term } => {
                if !self.host.sessions.contains_key(&term) {
                    return Err("That terminal is closed.".into());
                }
                self.sleep_terminal(term);
                Ok(Reply::Done)
            }
            HostCommand::Ping => Ok(Reply::Done),
            HostCommand::Outside(command) => self.outside_command(command),
            HostCommand::Linked => Ok(self.linked_reply()),
            HostCommand::Link { name, address, token } => {
                if !self.linked_on() {
                    return Err(super::guests::LINKED_OFF.into());
                }
                let name = name.trim();
                if name.is_empty() || name.contains([':', '/']) || name.len() > 64 {
                    return Err("Name the machine with letters and digits (no : or /).".into());
                }
                if address.trim().is_empty() {
                    return Err("Give the machine's address.".into());
                }
                let dir = self.store.dir().to_owned();
                let mut machines = super::agent_tools::read_linked(&dir);
                machines.retain(|m| !m.name.eq_ignore_ascii_case(name));
                machines.push(super::agent_tools::LinkedRecord {
                    name: name.to_owned(),
                    address: address.trim().to_owned(),
                    token: token.trim().to_owned(),
                    linked_ms: now_ms(),
                });
                super::agent_tools::save_linked(&dir, &machines)?;
                Ok(self.linked_reply())
            }
            HostCommand::Unlink { name } => {
                let dir = self.store.dir().to_owned();
                let mut machines = super::agent_tools::read_linked(&dir);
                let before = machines.len();
                machines.retain(|m| !m.name.eq_ignore_ascii_case(name.trim()));
                if machines.len() == before {
                    return Err(format!("No machine is linked as “{}”.", name.trim()));
                }
                super::agent_tools::save_linked(&dir, &machines)?;
                Ok(self.linked_reply())
            }
            HostCommand::Guest(command) => self.guest_command(command),
            HostCommand::LinkedThread { .. }
            | HostCommand::ContinueElsewhere { .. }
            | HostCommand::ReceiveContinuation(_)
            | HostCommand::Tailscale(_)
            | HostCommand::Devices(_)
            | HostCommand::Browser(_) => {
                Err("That is handled elsewhere.".into())
            }
            HostCommand::Resources => {
                let working = self.store.threads().filter(|t| t.status.is_busy()).count() as u32;
                Ok(Reply::Host(HostReply::Resources(HostResources { working, ..crate::resources::sample() })))
            }
            HostCommand::Share(_) => Err("Sharing this computer needs the background host; Orbit runs its engine in the window.".into()),
            HostCommand::Push(_) => Err("Push notifications need the background host; Orbit runs its engine in the window.".into()),
            HostCommand::ListDir { path } => list_host_dir(&path).map(|listing| Reply::Host(HostReply::Dir(listing))),
            HostCommand::Terminals => {
                let mut ids: Vec<TermId> = self.host.sessions.keys().copied().collect();
                ids.sort();
                Ok(Reply::Host(HostReply::Terminals(ids.into_iter().map(|t| self.term_session(t)).collect())))
            }
            HostCommand::NewTerminal { thread, cwd, cols, rows } => {
                self.new_terminal(thread, &cwd, TermSize::new(cols.max(2), rows.max(1)))
            }
            HostCommand::TerminalShell(set) => self.terminal_shell(set),
            HostCommand::ReattachTerminal { term, cols, rows, wake } => {
                if !self.host.sessions.contains_key(&term) {
                    return Err("That terminal is closed.".into());
                }
                self.attach_existing(term, TermSize::new(cols.max(2), rows.max(1)), wake)?;
                Ok(self.attach_reply(term))
            }
            HostCommand::ObserveTerminal { term } => {
                if !self.host.sessions.contains_key(&term) {
                    return Err("That terminal is closed.".into());
                }
                // No resize and no wake: the screens that own it decide.
                Ok(self.attach_reply(term))
            }
            HostCommand::Servers => list_servers(&self.server_owners()),
            HostCommand::StopServer { port, pid } => stop_server(port, pid, &self.server_owners()),
            HostCommand::Processes => Ok(Reply::Host(HostReply::Processes(self.processes_report()))),
            HostCommand::Signal { pid, signal } => self.processes_signal(pid, signal),
        }
    }

    /// Who runs what, for attributing local servers: the engine's process,
    /// the terminal shells and their threads, and threads' own worktrees.
    pub(crate) fn server_owners(&self) -> crate::ports::Owners {
        let terminals = self
            .terminals
            .ids()
            .into_iter()
            .filter_map(|term| Some((self.terminals.pid(term)?, self.session_thread(term))))
            .collect();
        let worktrees = self
            .store
            .threads()
            .filter(|t| !t.archived)
            .filter_map(|t| Some((std::path::PathBuf::from(t.workspace.worktree.as_ref()?), t.id)))
            .collect();
        crate::ports::Owners { engine: std::process::id(), terminals, worktrees }
    }

    /// What would stop if the host exited now. The host process fills in
    /// who it is.
    pub fn host_activity(&self) -> HostActivity {
        let mut working: Vec<ThreadId> = self
            .runtimes
            .iter()
            .filter(|(_, r)| r.turn.is_some() || r.held_prompt.is_some())
            .map(|(id, _)| *id)
            .collect();
        working.sort();
        let (mut terminals, mut busy) = (0, 0);
        for term in self.terminals.ids() {
            terminals += 1;
            // A terminal that is not a session runs one command (the CLI's
            // `RunInTerminal`) until it exits.
            if !self.host.sessions.contains_key(&term) || self.terminals.busy(term) {
                busy += 1;
            }
        }
        let sleeping = self.host.sessions.values().filter(|s| !matches!(s.state, Sleep::Awake)).count() as u32;
        HostActivity {
            working,
            busy_terminals: busy,
            terminals,
            sleeping_terminals: sleeping,
            next_automation_ms: self.store.automations().iter().filter_map(|a| a.next_run_ms()).min(),
            protocol: PROTOCOL_VERSION,
            started_ms: self.host.started_ms,
            keeping_awake: self.keeping_awake(),
            ..Default::default()
        }
    }

    // ── Hooks from the terminal paths ────────────────────────────────────

    /// An interactive terminal was opened (or woke) under `term`.
    pub(crate) fn host_terminal_opened(&mut self, term: TermId, cwd: &str) {
        let session = self.host.sessions.entry(term).or_insert_with(|| Session {
            cwd: cwd.to_owned(),
            last_io: Instant::now(),
            state: Sleep::Awake,
            held: None,
            restored: false,
        });
        session.last_io = Instant::now();
    }

    /// Output from a terminal. Returns whether to send it to clients (not
    /// while it is held for an attaching screen).
    pub(crate) fn host_terminal_output(&mut self, term: TermId) -> bool {
        match self.host.sessions.get_mut(&term) {
            Some(session) => {
                session.last_io = Instant::now();
                session.held.is_none()
            }
            None => true,
        }
    }

    /// Input for a terminal. Returns `true` when it was handled here: the
    /// terminal sleeps, and wakes to receive it.
    pub(crate) fn host_terminal_input(&mut self, term: TermId, data: &[u8]) -> bool {
        let Some(session) = self.host.sessions.get_mut(&term) else { return false };
        session.last_io = Instant::now();
        match &mut session.state {
            Sleep::Awake => false,
            Sleep::Stopping { size, wake, input, .. } => {
                wake.get_or_insert(*size);
                input.extend_from_slice(data);
                true
            }
            Sleep::Asleep { size, .. } => {
                let size = *size;
                if self.wake_terminal(term, size).is_ok() {
                    self.status_terminal_input(term, data);
                    self.terminals.input(term, data);
                }
                true
            }
        }
    }

    /// A terminal's shell exited. Returns `true` when that was a terminal
    /// going to sleep: the exit is not reported.
    pub(crate) fn host_terminal_exited(&mut self, term: TermId) -> bool {
        let Some(session) = self.host.sessions.get_mut(&term) else { return false };
        match std::mem::replace(&mut session.state, Sleep::Awake) {
            Sleep::Awake => {
                self.host.sessions.remove(&term);
                self.forget_saved(term);
                false
            }
            Sleep::Stopping { thread, size, wake, input } => {
                session.state = Sleep::Asleep { thread, size };
                self.terminals.remove_exited(term);
                if let Some(size) = wake
                    && self.wake_terminal(term, size).is_ok()
                    && !input.is_empty()
                {
                    self.terminals.input(term, &input);
                }
                true
            }
            asleep @ Sleep::Asleep { .. } => {
                session.state = asleep;
                true
            }
        }
    }

    /// The user closed a terminal. A sleeping one has no shell to exit, so
    /// its exit is reported here.
    pub(crate) fn host_terminal_closed(&mut self, term: TermId) {
        let Some(session) = self.host.sessions.get_mut(&term) else { return };
        match session.state {
            Sleep::Awake => {}
            // The exit is on its way; let it through as a real one.
            Sleep::Stopping { .. } => session.state = Sleep::Awake,
            Sleep::Asleep { .. } => {
                self.host.sessions.remove(&term);
                self.forget_saved(term);
                self.cli.exited(term, None);
                self.emit(Event::TerminalExited { term, code: None });
            }
        }
    }

    // ── Attach, sleep, wake ──────────────────────────────────────────────

    fn attach_terminal(&mut self, thread: ThreadId, cwd: &str, size: TermSize, wake: bool) -> CommandResult {
        if self.store.thread(thread).is_none() {
            return Err("That thread no longer exists.".into());
        }
        let existing = self.host.sessions.keys().copied().filter(|t| self.session_thread(*t) == Some(thread)).max();
        let term = match existing {
            Some(term) => {
                self.attach_existing(term, size, wake)?;
                term
            }
            None => {
                let term = self.open_terminal_as(None, cwd, size)?;
                self.bind_terminal(term, Some(thread))?;
                term
            }
        };
        Ok(self.attach_reply(term))
    }

    /// Another terminal for `thread`, beside the ones it has.
    fn new_terminal(&mut self, thread: ThreadId, cwd: &str, size: TermSize) -> CommandResult {
        if self.store.thread(thread).is_none() {
            return Err("That thread no longer exists.".into());
        }
        let term = self.open_terminal_as(None, cwd, size)?;
        self.bind_terminal(term, Some(thread))?;
        Ok(self.attach_reply(term))
    }

    /// A screen of `size` takes an existing session over: an awake one is
    /// resized, a sleeping one wakes (with `wake`) or will wake at it.
    fn attach_existing(&mut self, term: TermId, size: TermSize, wake: bool) -> Result<(), String> {
        match self.host.sessions.get_mut(&term).map(|s| &mut s.state) {
            Some(Sleep::Awake) => self.resize_for_attach(term, size),
            _ if wake => self.wake_terminal(term, size)?,
            // Asleep: it wakes at this screen's size.
            Some(Sleep::Asleep { size: stored, .. }) => *stored = size,
            _ => {}
        }
        Ok(())
    }

    /// The reply to an attach: the session and its scrollback. Output from
    /// now on is held until the screen says it drew the scrollback.
    fn attach_reply(&mut self, term: TermId) -> Reply {
        let total = self.output_total(term);
        let scrollback = self.cli.terminals.get(&term).map(|r| r.tail.replay()).unwrap_or_default();
        if let Some(session) = self.host.sessions.get_mut(&term) {
            session.held = Some((total, Instant::now()));
        }
        Reply::Host(HostReply::Terminal { session: self.term_session(term), scrollback })
    }

    /// A thread was deleted: its terminals close with it, awake or asleep.
    /// Closes the thread's terminals that run nothing (a shell at its
    /// prompt); a terminal busy with a program is left alone. How many
    /// closed.
    pub(crate) fn host_close_idle(&mut self, thread: ThreadId) -> usize {
        let mut terms: Vec<TermId> = self
            .host
            .sessions
            .keys()
            .copied()
            .filter(|t| self.session_thread(*t) == Some(thread) && !self.terminal_working(*t))
            .collect();
        terms.sort();
        for term in &terms {
            self.host_terminal_closed(*term);
            self.terminals.close(*term);
            self.status_terminal_closed(*term);
        }
        terms.len()
    }

    /// Whether one of the thread's terminals runs a program.
    pub(crate) fn host_thread_busy(&self, thread: ThreadId) -> bool {
        self.host.sessions.keys().any(|t| self.session_thread(*t) == Some(thread) && self.terminal_working(*t))
    }

    /// A program or an agent runs in the terminal.
    fn terminal_working(&self, term: TermId) -> bool {
        self.terminals.busy(term) || self.status.terminals.get(&term).is_some_and(|w| w.agent().is_some())
    }

    pub(crate) fn host_thread_deleted(&mut self, thread: ThreadId) {
        let mut terms: Vec<TermId> =
            self.host.sessions.keys().copied().filter(|t| self.session_thread(*t) == Some(thread)).collect();
        terms.sort();
        for term in terms {
            self.host_terminal_closed(term);
            self.terminals.close(term);
            self.status_terminal_closed(term);
        }
    }

    /// A screen of `size` takes the terminal over. A program drawing the
    /// whole screen is asked to redraw (a size change does that), since the
    /// scrollback may have lost the frame it is showing.
    fn resize_for_attach(&mut self, term: TermId, size: TermSize) {
        let same = self.terminals.size(term) == Some(size);
        if same && self.terminals.busy(term) && size.rows > 1 {
            let _ = self.terminals.resize(term, TermSize::new(size.cols, size.rows - 1));
        }
        let _ = self.terminals.resize(term, size);
    }

    /// Sends the output held for an attaching screen.
    fn release_held(&mut self, term: TermId) {
        let Some((at, _)) = self.host.sessions.get_mut(&term).and_then(|s| s.held.take()) else { return };
        let since = self.output_total(term).saturating_sub(at) as usize;
        if since == 0 {
            return;
        }
        if let Some(record) = self.cli.terminals.get(&term) {
            let data = record.tail.tail(since);
            self.emit(Event::TerminalOutput { term, data });
        }
    }

    /// Stops the shell, keeping the session and its scrollback.
    fn sleep_terminal(&mut self, term: TermId) {
        let Some(session) = self.host.sessions.get(&term) else { return };
        if !matches!(session.state, Sleep::Awake) {
            return;
        }
        let size = self.terminals.size(term).unwrap_or_default();
        let thread = self.session_thread(term);
        self.release_held(term);
        if let Some(session) = self.host.sessions.get_mut(&term) {
            session.state = Sleep::Stopping { thread, size, wake: None, input: Vec::new() };
        }
        if !self.terminals.close(term) {
            // Its shell already ended; no exit will come to finish this.
            if let Some(session) = self.host.sessions.get_mut(&term) {
                session.state = Sleep::Asleep { thread, size };
            }
        }
        self.status_terminal_closed(term);
        self.emit(Event::TerminalSleep { term, sleeping: true });
    }

    /// Starts a fresh shell for a sleeping terminal, under the same id.
    fn wake_terminal(&mut self, term: TermId, size: TermSize) -> Result<(), String> {
        let Some(session) = self.host.sessions.get_mut(&term) else { return Err("That terminal is closed.".into()) };
        let thread = match &mut session.state {
            Sleep::Awake => return Ok(()),
            Sleep::Stopping { wake, .. } => {
                *wake = Some(size);
                return Ok(());
            }
            Sleep::Asleep { thread, .. } => *thread,
        };
        session.state = Sleep::Awake;
        let cwd = session.cwd.clone();
        let restored = std::mem::take(&mut session.restored);
        if let Err(err) = self.open_terminal_as(Some(term), &cwd, size) {
            self.host.sessions.remove(&term);
            self.forget_saved(term);
            self.cli.exited(term, None);
            self.emit(Event::TerminalExited { term, code: None });
            return Err(err);
        }
        if let Some(thread) = thread
            && self.store.thread(thread).is_some()
        {
            let _ = self.bind_terminal(term, Some(thread));
        }
        if let Some(record) = self.cli.terminals.get_mut(&term) {
            record.info.running = true;
        }
        self.terminal_output(term, if restored { RESTORED } else { WOKE }.to_vec());
        self.emit(Event::TerminalSleep { term, sleeping: false });
        Ok(())
    }

    /// Periodic work: release stale holds, put idle terminals to sleep.
    pub(crate) fn host_tick(&mut self) {
        if self.host.sessions.is_empty() {
            return;
        }
        let now = Instant::now();
        if now >= self.host.next_process {
            self.host.next_process = now + PROCESS_EVERY;
            self.report_processes();
        }
        if now >= self.host.next_save {
            self.host.next_save = now + SAVE_EVERY;
            self.save_scrollback(false);
        }
        let stale: Vec<TermId> = self
            .host
            .sessions
            .iter()
            .filter(|(_, s)| s.held.is_some_and(|(_, at)| now - at >= HOLD_LIMIT))
            .map(|(t, _)| *t)
            .collect();
        for term in stale {
            self.release_held(term);
        }
        if now < self.host.next_check {
            return;
        }
        let Some(sleep_after) = self.host.sleep_after else { return };
        self.host.next_check = now + sleep_after.min(SLEEP_CHECK);
        // Sleeping terminals of deleted threads go for good.
        let orphans: Vec<TermId> = self
            .host
            .sessions
            .iter()
            .filter(|(_, s)| matches!(s.state, Sleep::Asleep { thread: Some(t), .. } if self.store.thread(t).is_none()))
            .map(|(t, _)| *t)
            .collect();
        for term in orphans {
            self.host_terminal_closed(term);
        }
        let idle: Vec<TermId> = self
            .host
            .sessions
            .iter()
            .filter(|(_, s)| matches!(s.state, Sleep::Awake) && s.held.is_none() && now - s.last_io >= sleep_after)
            .map(|(t, _)| *t)
            .collect();
        for term in idle {
            let agent = self.status.terminals.get(&term).is_some_and(|w| w.agent().is_some());
            let working = self
                .session_thread(term)
                .and_then(|t| self.runtimes.get(&t))
                .is_some_and(|r| r.turn.is_some() || r.held_prompt.is_some());
            if !agent && !working && !self.terminals.busy(term) {
                self.sleep_terminal(term);
            }
        }
    }

    // ── Helpers ──────────────────────────────────────────────────────────

    fn session_thread(&self, term: TermId) -> Option<ThreadId> {
        match &self.host.sessions.get(&term)?.state {
            Sleep::Awake => self.status.terminals.get(&term).and_then(|w| w.thread),
            Sleep::Stopping { thread, .. } | Sleep::Asleep { thread, .. } => *thread,
        }
    }

    fn stored_size(&self, term: TermId) -> Option<TermSize> {
        match &self.host.sessions.get(&term)?.state {
            Sleep::Awake => self.terminals.size(term),
            Sleep::Stopping { size, .. } | Sleep::Asleep { size, .. } => Some(*size),
        }
    }

    /// Bytes the terminal ever wrote (what the scrollback kept or dropped).
    fn output_total(&self, term: TermId) -> u64 {
        self.cli.terminals.get(&term).map_or(0, |r| r.tail.dropped() + r.tail.len() as u64)
    }

    fn term_session(&self, term: TermId) -> TermSession {
        let session = self.host.sessions.get(&term);
        let size = self.stored_size(term).unwrap_or_default();
        TermSession {
            term,
            thread: self.session_thread(term),
            cwd: session.map(|s| s.cwd.clone()).unwrap_or_default(),
            cols: size.cols,
            rows: size.rows,
            sleeping: session.is_some_and(|s| !matches!(s.state, Sleep::Awake)),
            busy: self.terminals.busy(term),
            process: self.host.process.get(&term).cloned().unwrap_or_default(),
            restored: session.is_some_and(|s| s.restored),
        }
    }

    // ── Shell override ───────────────────────────────────────────────────

    /// The shell interactive terminals start instead of the user's default:
    /// `ORBIT_TERMINAL_SHELL`, else the saved override. `None` when there
    /// is none or its program can't be found (then the default runs).
    pub(crate) fn shell_override(&mut self) -> Option<crate::terminal::Shell> {
        let line = shell_from_env().unwrap_or_else(|| self.saved_shell());
        if line.trim().is_empty() {
            return None;
        }
        let shell = crate::terminal::Shell::from_command_line(&line);
        if shell.is_none() {
            log::warn!("terminal shell “{line}” not found; using the default shell");
        }
        shell
    }

    fn saved_shell(&mut self) -> String {
        if self.host.shell.is_none() {
            let path = self.store.dir().join(SHELL_FILE);
            let saved = std::fs::read(&path)
                .ok()
                .and_then(|bytes| sonic_rs::from_slice::<ShellFile>(&bytes).ok())
                .map(|f| f.shell)
                .unwrap_or_default();
            self.host.shell = Some(saved);
        }
        self.host.shell.clone().unwrap_or_default()
    }

    /// [`HostCommand::TerminalShell`].
    fn terminal_shell(&mut self, set: Option<String>) -> CommandResult {
        if let Some(line) = set {
            let line = line.trim().to_owned();
            if !line.is_empty() && crate::terminal::Shell::from_command_line(&line).is_none() {
                let program = crate::terminal::command_words(&line).into_iter().next().unwrap_or_default();
                return Err(format!("“{program}” isn’t installed on this computer, or isn’t on its PATH."));
            }
            let bytes = sonic_rs::to_vec(&ShellFile { shell: line.clone() }).map_err(|e| e.to_string())?;
            crate::private_fs::write(&self.store.dir().join(SHELL_FILE), &bytes).map_err(|e| format!("Couldn’t save the shell: {e}"))?;
            self.host.shell = Some(line);
        }
        Ok(Reply::Host(HostReply::TerminalShell { shell: self.saved_shell(), from_env: shell_from_env() }))
    }

    // ── Foreground programs ──────────────────────────────────────────────

    /// Reports the foreground program of every awake terminal that changed.
    fn report_processes(&mut self) {
        let terms: Vec<TermId> =
            self.host.sessions.iter().filter(|(_, s)| matches!(s.state, Sleep::Awake)).map(|(t, _)| *t).collect();
        self.host.process.retain(|t, _| terms.contains(t));
        for term in terms {
            let Some(name) = self.terminals.foreground(term) else { continue };
            if self.host.process.get(&term) != Some(&name) {
                self.host.process.insert(term, name.clone());
                self.emit(Event::TerminalProcess { term, name });
            }
        }
    }

    // ── Saved scrollback ─────────────────────────────────────────────────

    /// Saves the scrollback of every session whose output changed since it
    /// was last saved (all of them with `all`).
    pub(crate) fn save_scrollback(&mut self, all: bool) {
        let dir = self.store.dir().join(SAVED_DIR);
        let mut terms: Vec<TermId> = self.host.sessions.keys().copied().collect();
        terms.sort();
        for term in terms {
            let total = self.output_total(term);
            if !all && self.host.saved.get(&term) == Some(&total) {
                continue;
            }
            let Some(session) = self.host.sessions.get(&term) else { continue };
            let size = self.stored_size(term).unwrap_or_default();
            let record = SavedTerm {
                term: term.to_string(),
                thread: self.session_thread(term).map(|t| t.to_string()),
                cwd: session.cwd.clone(),
                cols: size.cols,
                rows: size.rows,
            };
            let scrollback = self.cli.terminals.get(&term).map(|r| saved_tail(&r.tail.replay())).unwrap_or_default();
            match write_saved(&dir, &record, &scrollback) {
                Ok(()) => {
                    self.host.saved.insert(term, total);
                }
                Err(err) => log::debug!("could not save terminal {term}: {err}"),
            }
        }
    }

    /// A session ended for good: its saved scrollback goes.
    fn forget_saved(&mut self, term: TermId) {
        self.host.saved.remove(&term);
        self.host.process.remove(&term);
        if self.host.stopping {
            return;
        }
        let dir = self.store.dir().join(SAVED_DIR);
        for ext in ["json", "out"] {
            let _ = std::fs::remove_file(dir.join(format!("{term}.{ext}")));
        }
    }

    /// The engine stops: every session's scrollback is saved, and the
    /// shells that die with it keep theirs.
    pub(crate) fn host_shutdown(&mut self) {
        self.host.stopping = true;
        self.save_scrollback(true);
    }

    /// Brings back the terminals saved before the last shutdown, asleep
    /// with their scrollback. Those of deleted threads are dropped.
    pub(crate) fn restore_terminals(&mut self) {
        let dir = self.store.dir().join(SAVED_DIR);
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let record = std::fs::read(&path).ok().and_then(|b| sonic_rs::from_slice::<SavedTerm>(&b).ok());
            let Some((record, term)) = record.and_then(|r| r.term.parse::<TermId>().ok().map(|t| (r, t))) else {
                let _ = std::fs::remove_file(&path);
                continue;
            };
            let thread = record.thread.as_deref().and_then(|t| t.parse::<ThreadId>().ok());
            let out = dir.join(format!("{term}.out"));
            if thread.is_some_and(|t| self.store.thread(t).is_none()) || self.host.sessions.contains_key(&term) {
                let _ = std::fs::remove_file(&path);
                let _ = std::fs::remove_file(&out);
                continue;
            }
            observe_raw_id(term.0);
            let scrollback = std::fs::read(&out).unwrap_or_default();
            let mut terminal = super::cli::TermRecord::interactive(term, record.cwd.clone());
            terminal.info.running = false;
            terminal.tail.push(&scrollback);
            let total = terminal.tail.dropped() + terminal.tail.len() as u64;
            self.cli.terminals.insert(term, terminal);
            let size = TermSize::new(record.cols.max(2), record.rows.max(1));
            self.host.sessions.insert(
                term,
                Session { cwd: record.cwd, last_io: Instant::now(), state: Sleep::Asleep { thread, size }, held: None, restored: true },
            );
            self.host.saved.insert(term, total);
        }
    }
}

/// `terminal.json`.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct ShellFile {
    #[serde(default)]
    shell: String,
}

/// `terminals/<term>.json`: where a saved terminal ran.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedTerm {
    term: String,
    thread: Option<String>,
    cwd: String,
    cols: u16,
    rows: u16,
}

fn shell_from_env() -> Option<String> {
    std::env::var("ORBIT_TERMINAL_SHELL").ok().filter(|s| !s.trim().is_empty())
}

/// The part of a replay that is saved: its last [`SAVE_LINES`] lines, at
/// most [`SAVE_BYTES`], with the modes in effect where it starts (so a
/// program on the alternate screen is replayed there).
pub(crate) fn saved_tail(replay: &[u8]) -> Vec<u8> {
    let mut cut = replay.len().saturating_sub(SAVE_BYTES);
    if let Some(at) = memchr::memrchr_iter(b'\n', replay).nth(SAVE_LINES) {
        cut = cut.max(at + 1);
    }
    if cut == 0 {
        return replay.to_vec();
    }
    // One byte more, so the ring's cut lands on the newline before `cut` and
    // its replay starts at the line after it.
    let mut ring = crate::terminal::Scrollback::new(replay.len() - cut + 1);
    ring.push(replay);
    ring.replay()
}

fn write_saved(dir: &std::path::Path, record: &SavedTerm, scrollback: &[u8]) -> std::io::Result<()> {
    crate::private_fs::create_dir_all(dir)?;
    let term = &record.term;
    crate::private_fs::write(&dir.join(format!("{term}.out")), scrollback)?;
    let json = sonic_rs::to_vec(record).map_err(std::io::Error::other)?;
    crate::private_fs::write(&dir.join(format!("{term}.json")), &json)
}
