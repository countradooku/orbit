//! The background host: what keeps it running, and terminals that outlive
//! the app.
//!
//! On a desktop the engine runs in `orbitd --local`, a per-user host process
//! the app starts and connects to (see `docs/HOST.md`). These commands let a
//! client ask what the host is busy with, keep it alive across an app
//! restart, restart it (an update), and re-attach terminals with their
//! scrollback. None of these types are logged.

use bitcode::{Decode, Encode};

use crate::ids::*;
use crate::model::{Item, Thread};

/// What [`Command::Host`](crate::Command::Host) asks.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum HostCommand {
    /// What keeps the host busy. Replies [`HostReply::Activity`].
    Activity,
    /// This connection is an app window: the host's lifetime follows the
    /// windows connected to it (see [`KeepRunning`]). Handled by the host
    /// process; an in-process engine replies `Done`.
    AttachUi,
    /// Keep running for at least `ms` even with no window connected, so
    /// the app can restart (an update) without the host exiting under it.
    Hold { ms: u64 },
    /// Restart the host process: now, or once nothing is working. The
    /// app starts the new one when it reconnects. Fails in-process.
    Restart { when: RestartWhen },
    /// Re-attach the thread's terminal, or open one in `cwd` when it has
    /// none. With `wake`, a sleeping terminal is woken; without, it stays
    /// asleep (a screen restored at startup shows it until it is focused).
    /// Replies [`HostReply::Terminal`].
    AttachTerminal { thread: ThreadId, cwd: String, cols: u16, rows: u16, wake: bool },
    /// The screen that sent `AttachTerminal` has drawn the scrollback:
    /// send the output held since the reply. (Held so that nothing is lost
    /// or drawn twice between the reply and the screen taking over; it is
    /// released after a few seconds anyway.)
    TerminalReady { term: TermId },
    /// Wake a sleeping terminal (a fresh shell in the same folder, the
    /// scrollback kept). `Done` when it is awake already.
    WakeTerminal { term: TermId },
    /// Put a terminal to sleep now: its shell stops, its scrollback stays.
    SleepTerminal { term: TermId },
    /// The interactive terminals the host keeps. Replies
    /// [`HostReply::Terminals`].
    Terminals,
    /// Answered at once with `Done`: a client measures its round trip to
    /// the host (the latency a remote host's status shows).
    Ping,
    /// A folder anywhere on the host's file system, for picking a project
    /// folder on a host the client cannot browse itself (a remote or WSL
    /// host). An empty `path` is the user's home folder. Hidden entries are
    /// listed; nothing is filtered by ignore files. Replies
    /// [`HostReply::Dir`].
    ListDir { path: String },
    /// Sharing this computer with other devices over the network; handled
    /// by the background host. Replies [`HostReply::Share`].
    Share(ShareCommand),
    /// Opens another terminal for the thread in `cwd`, beside the ones it
    /// has (a split or a new tab). Replies [`HostReply::Terminal`] with
    /// an empty scrollback; send `TerminalReady` once it is drawn.
    NewTerminal { thread: ThreadId, cwd: String, cols: u16, rows: u16 },
    /// Re-attaches one terminal by id, with its scrollback: a screen that
    /// went away (its thread view was dropped, or the connection came
    /// back) and shows that terminal again. `wake` as for
    /// `AttachTerminal`. Fails when the terminal is closed. Replies
    /// [`HostReply::Terminal`].
    ReattachTerminal { term: TermId, cols: u16, rows: u16, wake: bool },
    /// Watches one terminal without taking it over: the session and its
    /// scrollback, like `ReattachTerminal`, but the terminal keeps its size,
    /// a sleeping one stays asleep, and nothing is typed into it. What a
    /// read-only device may do with a terminal ([`crate::Command::allowed_read_only`]);
    /// send `TerminalReady` once the scrollback is drawn. Fails when the
    /// terminal is closed. Replies [`HostReply::Terminal`].
    ObserveTerminal { term: TermId },
    /// Reads (`None`) or sets the shell new terminals on this host start
    /// instead of the user's default: a program and its arguments (`fish`,
    /// `/bin/zsh -l`, `pwsh -NoLogo`); empty goes back to the default. A
    /// preference of the host (`<data>/terminal.json`); the
    /// `ORBIT_TERMINAL_SHELL` environment variable overrides it. Replies
    /// [`HostReply::TerminalShell`].
    TerminalShell(Option<String>),
    /// How busy the host's computer is, for choosing where a new thread
    /// runs (load balancing). Replies [`HostReply::Resources`].
    Resources,
    /// The local servers listening on this host's loopback or every
    /// address, each attributed to the thread that started it where the
    /// host can tell. Replies [`HostReply::Servers`].
    Servers,
    /// Stops the local server process `pid` listening on `port`. Refused
    /// unless a fresh look finds it still listening there and started by
    /// Orbit (an agent or a terminal of a thread): never another program.
    StopServer { port: u16, pid: u32 },
    /// The engine's process tree (the engine, its agents, their tools and
    /// the terminals' shells) with CPU and memory, and the recent history
    /// of the tree's totals. Sampling runs while someone asks, for a few
    /// minutes after. Replies [`HostReply::Processes`].
    Processes,
    /// Sends `signal` to one of the engine's descendants (never the engine
    /// itself, nor a process outside its tree). Replies `Done`.
    Signal { pid: u32, signal: ProcessSignal },
    /// Push notifications to paired devices through a relay (see
    /// `docs/RELAY.md`); handled by the background host. Replies
    /// [`HostReply::Push`].
    Push(PushCommand),
    /// Outside agents: their sign-ins and the milestone feed (see
    /// [`crate::outside`]). Replies [`HostReply::Outside`].
    Outside(crate::outside::OutsideCommand),
    /// The machines linked to this host (another Orbit host each, with a
    /// name; see `linked-machines.json`). Replies [`HostReply::Linked`].
    Linked,
    /// One of a linked machine's threads with its timeline, read now for a
    /// read-only view here. Replies [`HostReply::LinkedThread`].
    LinkedThread { machine: String, thread: String },
    /// Links another Orbit host as `name` (its address and a token it
    /// accepts), replacing a link of that name. Replies
    /// [`HostReply::Linked`].
    Link { name: String, address: String, token: String },
    /// Forgets a linked machine. Replies [`HostReply::Linked`].
    Unlink { name: String },
    /// Moves a thread to a linked machine: its conversation (as a handoff)
    /// with its unpushed commits, uncommitted edits and new files. The
    /// thread there starts on its own worktree of the same repository; this
    /// one settles with a note saying where it went. Refused while the
    /// thread works. Replies `Reply::Text` with the new thread's id.
    ContinueElsewhere { thread: ThreadId, machine: String },
    /// A thread continued from another machine (what `ContinueElsewhere`
    /// sends). Replies `Reply::Thread`.
    ReceiveContinuation(Box<Continuation>),
    /// Guest links: one thread shared with a browser guest. Replies
    /// [`HostReply::Guest`].
    Guest(crate::guest::GuestCommand),
    /// Tailscale HTTPS serve of the web listener. Replies
    /// [`HostReply::Tailscale`].
    Tailscale(crate::guest::TailscaleCommand),
    /// The iOS Simulators and Android devices the host sees: their list,
    /// screens and input (see [`crate::devices`]). Replies
    /// [`HostReply::Devices`] or `Done`.
    Devices(crate::devices::DeviceCommand),
    /// Pages of a headless browser on the host, streamed as a screencast
    /// (see [`crate::devices`]). Replies [`HostReply::Browser`] or `Done`.
    Browser(crate::devices::HostBrowserCommand),
}

/// A thread on its way to another machine ([`HostCommand::ContinueElsewhere`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Continuation {
    /// The machine it comes from.
    pub from: String,
    pub title: String,
    /// The repository's `origin`, to find the same project there.
    pub remote_url: String,
    /// The project's name, when no project there has that remote.
    pub project: String,
    pub branch: String,
    /// The commit the work is on.
    pub head: String,
    /// `git bundle` of the commits not on any remote (empty: none).
    pub bundle: Vec<u8>,
    /// `git diff --binary HEAD`: uncommitted edits (empty: none).
    pub patch: Vec<u8>,
    /// Files git doesn't track yet, by path in the repository.
    pub files: Vec<(String, Vec<u8>)>,
    /// The conversation, as a handoff for the agent there.
    pub handoff: String,
    pub handoff_turns: u32,
}

/// A machine linked to this host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct LinkedMachine {
    pub name: String,
    pub address: String,
    pub linked_ms: u64,
}

/// A linked machine's thread, read-only ([`HostCommand::LinkedThread`]).
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct LinkedThreadView {
    pub machine: String,
    pub thread: Thread,
    pub items: Vec<Item>,
}

/// What [`HostCommand::Signal`] sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ProcessSignal {
    /// Ask it to stop (SIGINT; Ctrl-C).
    Interrupt,
    /// Ask it to end (SIGTERM; on Windows, the same as `Kill`).
    Terminate,
    /// End it now (SIGKILL; `TerminateProcess`).
    Kill,
}

impl ProcessSignal {
    pub const ALL: [ProcessSignal; 3] = [ProcessSignal::Interrupt, ProcessSignal::Terminate, ProcessSignal::Kill];

    pub fn label(self) -> &'static str {
        match self {
            ProcessSignal::Interrupt => "Interrupt (SIGINT)",
            ProcessSignal::Terminate => "Terminate (SIGTERM)",
            ProcessSignal::Kill => "Kill (SIGKILL)",
        }
    }
}

/// One process of the engine's tree.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProcessInfo {
    pub pid: u32,
    /// `None` for the engine itself (the tree's root).
    pub parent: Option<u32>,
    /// The executable's name (`claude`, `node`, `zsh`).
    pub name: String,
    /// The command line, shortened to 400 characters. Arguments that look
    /// like secrets (`--token x`, `KEY=…`) are masked.
    pub command: String,
    /// CPU since the previous sample, in tenths of a percent of one core
    /// (`1234` is 123.4 %); 0 on the first sample.
    pub cpu_permille: u32,
    /// Resident memory in bytes.
    pub memory: u64,
    /// When it started (Unix ms; 0 when unknown).
    pub started_ms: u64,
}

/// One sample of the tree's totals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ResourceSample {
    pub at_ms: u64,
    pub cpu_permille: u32,
    pub memory: u64,
    pub processes: u32,
}

/// The engine's process tree now, and its history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProcessReport {
    /// The engine first, then its descendants depth-first, children by pid.
    pub processes: Vec<ProcessInfo>,
    /// Oldest first, one every few seconds, up to an hour.
    pub history: Vec<ResourceSample>,
}

/// What [`HostCommand::Share`] asks (see `docs/REMOTE.md`, "Share this
/// computer").
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ShareCommand {
    Status,
    /// Listen on `listen` (`ip:port`) for paired devices.
    Enable { listen: String },
    /// Stop listening; paired devices stay paired.
    Disable,
    /// A fresh pairing code (the previous one stops working).
    NewCode,
    /// Lets the device that asked in `request` in, or not.
    Confirm { request: u64, accept: bool },
    /// Forgets a paired device and closes its connections.
    Revoke { device: String },
    /// Lets a paired device read and triage threads only (settle, snooze,
    /// wake, mark read), or everything again. Its connections reconnect
    /// with the new access.
    SetReadOnly { device: String, read_only: bool },
    /// Runs `tailscale serve` for the listener, or stops it: the shared
    /// host then has a stable name on the tailnet with Tailscale's
    /// certificate (`wss://<machine>.<tailnet>.ts.net:8443/`), which
    /// pairing links carry.
    Serve { on: bool },
}

/// Whether this computer is shared, and with whom.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ShareStatus {
    pub enabled: bool,
    /// `ip:port` listened on (or to listen on).
    pub listen: String,
    /// Why listening failed.
    pub error: Option<String>,
    /// Addresses other devices can use, the most private first.
    pub addresses: Vec<ShareAddress>,
    pub code: Option<PairingCode>,
    pub pending: Vec<PairRequest>,
    pub devices: Vec<PairedDevice>,
    /// The host's public key for the encrypted transport (64 hex digits):
    /// pairing links carry it and paired devices pin it.
    pub key: String,
    /// Tailscale serves the listener ([`ShareCommand::Serve`]):
    /// `wss://<machine>.<tailnet>.ts.net:8443/`; empty when it doesn't.
    pub serve_url: String,
    /// `tailscale serve` was asked for and is starting or stopping.
    pub serve_busy: bool,
    /// Why Tailscale can't serve it, with the fix.
    pub serve_error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ShareAddress {
    /// An IP address of this computer.
    pub ip: String,
    /// "Tailscale", "Local network".
    pub label: String,
    /// The network encrypts traffic itself (Tailscale's WireGuard).
    pub encrypted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PairingCode {
    /// `ABCD-EFGH`.
    pub code: String,
    pub expires_ms: u64,
}

/// A device asking to pair, waiting for the user here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PairRequest {
    pub id: u64,
    /// The name the device gave.
    pub device: String,
    /// Shown on both screens; the user checks they match.
    pub verify: String,
    /// Its network address.
    pub from: String,
    pub at_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    pub paired_ms: u64,
    pub last_seen_ms: u64,
    /// Connected now.
    pub connected: bool,
    /// Reads and triages threads only ([`ShareCommand::SetReadOnly`]).
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum HostReply {
    Activity(HostActivity),
    /// The attached terminal and the output to replay into a fresh screen.
    Terminal { session: TermSession, scrollback: Vec<u8> },
    Terminals(Vec<TermSession>),
    Dir(DirListing),
    Share(Box<ShareStatus>),
    Processes(ProcessReport),
    /// The shell override in force (empty: the user's default), and the
    /// one the environment imposes over it, if any.
    TerminalShell { shell: String, from_env: Option<String> },
    Resources(HostResources),
    /// Sorted: servers of a thread first, then others Orbit started, then
    /// the rest, each by port.
    Servers(Vec<LocalServer>),
    Push(PushStatus),
    Outside(crate::outside::OutsideReply),
    Linked(Vec<LinkedMachine>),
    LinkedThread(Box<LinkedThreadView>),
    Guest(crate::guest::GuestReply),
    Tailscale(crate::guest::TailscaleStatus),
    Devices(crate::devices::DeviceReply),
    Browser(crate::devices::HostBrowserReply),
}

/// A computer's load, as [`HostCommand::Resources`] reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct HostResources {
    /// Logical CPUs.
    pub cpu_count: u32,
    /// How busy they are, in thousandths, over the last few seconds;
    /// `None` until a second sample was taken.
    pub cpu_busy_permille: Option<u32>,
    pub memory_total: u64,
    pub memory_available: u64,
    /// Turns running on this host now.
    pub working: u32,
}

/// A process listening for connections on the host's loopback (or every
/// address), as [`HostCommand::Servers`] finds it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct LocalServer {
    pub port: u16,
    pub pid: u32,
    /// The process's name (`node`, `python3`).
    pub process: String,
    /// The thread whose agent or terminal started it, when known.
    pub thread: Option<ThreadId>,
    /// Started by Orbit (one of its agents or terminals): it may be stopped
    /// with [`HostCommand::StopServer`].
    pub orbit: bool,
}

/// A folder on the host, as [`HostCommand::ListDir`] lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct DirListing {
    /// The folder, absolute and normalized, as the host writes paths.
    pub path: String,
    /// Its parent; `None` at a root.
    pub parent: Option<String>,
    /// The user's home folder on the host.
    pub home: String,
    /// The host's operating system (`linux`, `macos`, `windows`).
    pub os: String,
    /// Sub-folders first, then files, each sorted by name; at most
    /// [`crate::MAX_DIR_ENTRIES`].
    pub entries: Vec<crate::workspace::DirEntry>,
    /// Whether the folder is a git repository's top level.
    pub repo: bool,
}

/// When a requested restart happens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum RestartWhen {
    /// Once no agent works and no terminal runs a command.
    #[default]
    WhenIdle,
    /// Now: running agents and terminals are stopped.
    Now,
}

/// Whether the host keeps agents and terminals running once the last app
/// window closes. A preference of this computer (`<data>/host.json`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum KeepRunning {
    /// Until the computer restarts or the user quits it.
    Always,
    /// While an agent works, a terminal runs a command or an automation is
    /// due soon; then it exits after a grace period.
    #[default]
    WhileWorking,
    /// Exits shortly after the app closes, stopping agents and terminals.
    Never,
}

impl KeepRunning {
    pub const ALL: [KeepRunning; 3] = [KeepRunning::Always, KeepRunning::WhileWorking, KeepRunning::Never];

    /// The stable name used in `host.json`.
    pub fn key(self) -> &'static str {
        match self {
            KeepRunning::Always => "always",
            KeepRunning::WhileWorking => "while_working",
            KeepRunning::Never => "never",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            KeepRunning::Always => "Always",
            KeepRunning::WhileWorking => "While working",
            KeepRunning::Never => "Never",
        }
    }
}

/// What the host is busy with, and who it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct HostActivity {
    /// Threads with a running turn.
    pub working: Vec<ThreadId>,
    /// Interactive terminals whose shell runs a command (a dev server, a
    /// build, an agent CLI).
    pub busy_terminals: u32,
    /// Open terminals, sleeping ones excluded.
    pub terminals: u32,
    pub sleeping_terminals: u32,
    /// The next scheduled automation run (Unix ms).
    pub next_automation_ms: Option<u64>,
    /// Filled in by the host process (zero in-process).
    pub pid: u32,
    /// The host's Orbit version.
    pub version: String,
    pub protocol: u16,
    pub started_ms: u64,
    /// App windows connected now.
    pub windows: u32,
    /// A restart waits for the work to finish.
    pub restart_pending: bool,
    /// The engine keeps the computer from sleeping while agents work
    /// (`SessionSettings::keep_awake`).
    pub keeping_awake: bool,
}

/// How soon a scheduled automation must be for the host to stay up for it.
pub const AUTOMATION_SOON_MS: u64 = 10 * 60 * 1000;

impl HostActivity {
    /// Something would stop if the host exited now.
    pub fn is_live(&self, now_ms: u64) -> bool {
        !self.working.is_empty()
            || self.busy_terminals > 0
            || self.next_automation_ms.is_some_and(|t| t <= now_ms.saturating_add(AUTOMATION_SOON_MS))
    }

    /// "2 agents are working", "an agent is working and 1 terminal runs a
    /// command", or `None` when nothing runs.
    pub fn summary(&self) -> Option<String> {
        let agents = match self.working.len() {
            0 => None,
            1 => Some("an agent is working".to_owned()),
            n => Some(format!("{n} agents are working")),
        };
        let terms = match self.busy_terminals {
            0 => None,
            1 => Some("a terminal runs a command".to_owned()),
            n => Some(format!("{n} terminals run commands")),
        };
        match (agents, terms) {
            (Some(a), Some(t)) => Some(format!("{a} and {t}")),
            (a, t) => a.or(t),
        }
    }
}

/// An interactive terminal the host keeps.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TermSession {
    pub term: TermId,
    pub thread: Option<ThreadId>,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    /// Its shell was stopped to save resources; it restarts on focus.
    pub sleeping: bool,
    /// Its shell runs a command.
    pub busy: bool,
    /// The program in the foreground (`vim`, `cargo`, or the shell itself
    /// at its prompt); empty when unknown. Updates arrive as
    /// `Event::TerminalProcess`.
    pub process: String,
    /// Its shell was started again after Orbit restarted: the scrollback is
    /// the previous shell's, saved to disk.
    pub restored: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};
    use crate::wire::{Command, Reply};

    #[test]
    fn host_messages_round_trip() {
        let cmd = Command::Host(HostCommand::AttachTerminal { thread: ThreadId(3), cwd: "/r".into(), cols: 80, rows: 24, wake: true });
        assert_eq!(decode::<Command>(&encode(&cmd)).unwrap(), cmd);
        for cmd in [
            HostCommand::NewTerminal { thread: ThreadId(3), cwd: "/r".into(), cols: 80, rows: 24 },
            HostCommand::ReattachTerminal { term: TermId(4), cols: 80, rows: 24, wake: false },
            HostCommand::ObserveTerminal { term: TermId(4) },
        ] {
            let cmd = Command::Host(cmd);
            assert_eq!(decode::<Command>(&encode(&cmd)).unwrap(), cmd);
        }
        let reply = Reply::Host(HostReply::Terminal {
            session: TermSession {
                term: TermId(4),
                thread: Some(ThreadId(3)),
                cwd: "/r".into(),
                cols: 80,
                rows: 24,
                sleeping: false,
                busy: true,
                process: "vim".into(),
                restored: true,
            },
            scrollback: b"hello\r\n".to_vec(),
        });
        assert_eq!(decode::<Reply>(&encode(&reply)).unwrap(), reply);
    }

    #[test]
    fn servers_round_trip() {
        let cmd = Command::Host(HostCommand::StopServer { port: 5173, pid: 4242 });
        assert_eq!(decode::<Command>(&encode(&cmd)).unwrap(), cmd);
        let reply = Reply::Host(HostReply::Servers(vec![LocalServer {
            port: 5173,
            pid: 4242,
            process: "node".into(),
            thread: Some(ThreadId(9)),
            orbit: true,
        }]));
        assert_eq!(decode::<Reply>(&encode(&reply)).unwrap(), reply);
    }

    #[test]
    fn liveness_and_summary() {
        let now = 1_000_000;
        let mut a = HostActivity::default();
        assert!(!a.is_live(now));
        assert_eq!(a.summary(), None);
        a.next_automation_ms = Some(now + AUTOMATION_SOON_MS + 1);
        assert!(!a.is_live(now), "an automation hours away does not keep the host up");
        a.next_automation_ms = Some(now + 60_000);
        assert!(a.is_live(now));
        a.next_automation_ms = None;
        a.working = vec![ThreadId(1), ThreadId(2)];
        a.busy_terminals = 1;
        assert!(a.is_live(now));
        assert_eq!(a.summary().unwrap(), "2 agents are working and a terminal runs a command");
        for k in KeepRunning::ALL {
            assert_eq!(KeepRunning::from_key(k.key()), Some(k));
        }
    }
}

/// What [`HostCommand::Push`] asks. `Configure`, `Test` and `Forget` are for
/// the computer itself; `Register`, `Unregister` and `LiveActivity` for a
/// paired device, about itself.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PushCommand {
    Status,
    /// "Publish agent activity" on or off, and the relay to publish to.
    Configure(PushConfig),
    /// Push to the device that asks: where to reach it, the key to seal
    /// with, and what it wants.
    Register(PushRegistration),
    /// Stop pushing to the device that asks.
    Unregister,
    /// A Live Activity the device started for `thread` and the token APNs
    /// gave that activity (empty when it ended).
    LiveActivity { thread: ThreadId, token: String },
    /// A test notification to every registered device.
    Test,
    /// Stop pushing to one device.
    Forget { device: String },
}

/// Bits of [`PushRegistration::alerts`].
pub mod push_alerts {
    pub const FINISHED: u8 = 1;
    pub const FAILED: u8 = 1 << 1;
    pub const APPROVAL: u8 = 1 << 2;
    pub const QUESTION: u8 = 1 << 3;
    pub const INPUT: u8 = 1 << 4;
    pub const ALL: u8 = FINISHED | FAILED | APPROVAL | QUESTION | INPUT;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PushConfig {
    /// Off until turned on.
    pub enabled: bool,
    /// The relay's address (`https://relay.example.com`). Empty: only
    /// UnifiedPush endpoints, which the host posts to itself.
    pub relay_url: String,
    /// The host token the relay's operator issued. Empty keeps the saved
    /// one; it is never sent back.
    pub relay_token: String,
}

/// How a device is reached.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PushService {
    /// `topic` is the app's bundle id; `sandbox` for development builds.
    Apns { token: String, topic: String, sandbox: bool },
    Fcm { token: String },
    /// A UnifiedPush endpoint (ntfy or another distributor).
    UnifiedPush { endpoint: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PushRegistration {
    pub service: PushService,
    /// The key notices are sealed with: 32 random bytes the device made for
    /// this host, URL-safe base64. The relay never sees it.
    pub key: String,
    /// Alerts wanted ([`push_alerts`] bits).
    pub alerts: u8,
    /// Live Activity (iOS) or ongoing-notification (Android) updates for
    /// running turns.
    pub live: bool,
    /// APNs push-to-start token for Live Activities (iOS 17.2+); empty
    /// when none.
    pub live_start_token: String,
    /// Silent glances for widgets (waiting and running counts).
    pub glance: bool,
}

/// Whether this host publishes agent activity, and to which devices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PushStatus {
    pub enabled: bool,
    pub relay_url: String,
    /// A relay token is saved.
    pub has_token: bool,
    /// Why the last publish or the relay's inbox failed.
    pub error: Option<String>,
    pub devices: Vec<PushDevice>,
    /// For the device that asked: where to drop its sealed answers (the
    /// relay's drop box for it); empty elsewhere or without a relay.
    pub mailbox: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PushDevice {
    /// The paired device's id.
    pub id: String,
    pub name: String,
    /// "APNs", "FCM", "UnifiedPush".
    pub service: String,
    pub alerts: u8,
    pub live: bool,
    pub glance: bool,
    pub last_push_ms: u64,
    /// The last push's failure, empty when it went.
    pub error: String,
}
