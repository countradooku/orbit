//! The application's connection to the engine, on every host it shows.
//!
//! `AppState` owns one session per connected host: its [`Backend`] and
//! UI-agnostic [`ClientState`]. The window shows one host at a time, the
//! *active* session; the others stay connected in the background (their
//! thread records stay current, so the host switcher shows what waits on
//! the user everywhere, and switching back is instant). See
//! `docs/REMOTE.md` for why the window switches between hosts instead of
//! merging their threads.
//!
//! One foreground task per session drains its feed in batches; the active
//! session's batches are applied once and announced as narrowly as
//! possible:
//!
//! * `cx.notify()` only when shell records changed (sidebar, inbox, fleet
//!   observe this entity);
//! * [`AppEvent::Timeline`] for one thread's items (only that thread's view
//!   subscribes);
//! * [`AppEvent::Usage`] for the live context meter.
//!
//! A streamed token therefore re-renders one message, never the window.
//! A background session's batches update its records only.
//!
//! With a background host (`docs/HOST.md`), here or remote, it also
//! attaches this window to the host on every connection, learns which
//! terminals the host kept, and tells the window about the host
//! ([`AppEvent::Host`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;
use orbit_core::{EngineHandle, EngineOptions};
use orbit_net::host::{HostLink, LocalHost};
use orbit_net::remote::hosts::LOCAL_ID;
use orbit_net::remote::{HostEntry, HostKind, HostsFile, LinkPhase, RemoteLink, Tools};
use orbit_net::state::{ClientState, ItemChange};
use orbit_net::{Backend, ConnectionStatus, Forwards};
use orbit_proto::*;

use crate::host::HostNotice;
use crate::shell::WindowMemory;

pub enum AppEvent {
    /// A thread's timeline changed. `None` means it was (re)loaded whole.
    Timeline { thread: ThreadId, changes: Option<Vec<ItemChange>> },
    /// A page of earlier turns joined a thread's timeline
    /// ([`AppState::load_earlier`]).
    Earlier(ThreadId),
    Usage(ThreadId),
    Workspace(ThreadId),
    TerminalOutput { term: TermId, data: Vec<u8> },
    TerminalExited { term: TermId, code: Option<i32> },
    /// A composer's saved draft changed (here or on another client).
    Draft(DraftTarget),
    /// A team or race changed (`crate::teams` views listen).
    Teams,
    /// A checkout's git status changed.
    Git(WorkspaceRoot),
    /// A thread's run targets started, ended or were stopped.
    Runs(ThreadId),
    /// A terminal's shell was stopped to save resources, or started again.
    TerminalSleep { term: TermId, sleeping: bool },
    /// The connection came back after it was lost (the host may have
    /// restarted): screens attached to the host attach again.
    Reconnected,
    /// The host's kept terminals were read ([`AppState::take_kept_terminals`]).
    HostTerminals,
    /// Something to tell the user about the background host.
    Host(HostNotice),
    /// A plugin asked to show a notification (it holds that capability).
    PluginNotice { title: String, body: String },
    /// A clone advanced, stalled or ended (its state is in
    /// `state().clones`).
    Clone(u64),
    /// The program in a terminal's foreground changed (its tab label).
    TerminalProcess { term: TermId, name: String },
}

/// How to reach one host: what [`connect`] returns.
pub struct Connection {
    pub entry: HostEntry,
    pub backend: Backend,
    /// This computer's background host, when the engine runs in one.
    pub host: Option<LocalHost>,
    /// An SSH or WSL host's link (its probe and install state).
    pub link: Option<Arc<RemoteLink>>,
    /// Why the engine runs in this process instead of the background host.
    pub fallback: Option<String>,
}

/// The engine runs in this process: asked for, for tests and benchmarks.
pub fn in_process_requested() -> bool {
    std::env::var("ORBIT_IN_PROCESS").is_ok_and(|v| !v.is_empty() && v != "0")
        || std::env::args().any(|a| a == "--in-process")
}

/// Starts reaching `entry` without waiting for it (blocking only to start
/// an engine in this process).
pub fn connect(entry: &HostEntry, data_dir: &Path, tools: &Tools) -> std::io::Result<Connection> {
    let only = |backend| Connection { entry: entry.clone(), backend, host: None, link: None, fallback: None };
    Ok(match &entry.kind {
        // Windows: this computer's engine in a WSL distro, reached and
        // installed as a WSL host is (Settings › Hosts › This computer).
        HostKind::Local if let wsl @ HostKind::Wsl { .. } = HostsFile::load(data_dir).local_backend.kind(cfg!(windows)) => {
            let link = RemoteLink::new(HostEntry { kind: wsl, ..entry.clone() }, tools.clone());
            Connection { link: Some(link.clone()), ..only(Backend::Remote(link.connect()?)) }
        }
        HostKind::Local => {
            let data = data_dir.to_owned();
            let in_process = move || {
                let engine = EngineHandle::start(EngineOptions { data_dir: data.clone(), probe_providers: true })?;
                engine.set_delegate(std::sync::Arc::new(orbit_net::linked::LinkedMachines::new(data)));
                Ok(engine)
            };
            if in_process_requested() {
                only(Backend::Local(in_process()?))
            } else {
                let chosen = orbit_net::host::local_backend(data_dir.to_owned(), orbit_net::host::locate_binary(), in_process)?;
                Connection { host: chosen.host, fallback: chosen.fallback, ..only(chosen.backend) }
            }
        }
        // Over its best route, moving when the network changes.
        HostKind::Url { .. } => only(Backend::Remote(orbit_net::routes::connect(entry.clone(), data_dir.to_owned(), tools.clone())?)),
        HostKind::Ssh { .. } | HostKind::Wsl { .. } => {
            let link = RemoteLink::new(entry.clone(), tools.clone());
            Connection { link: Some(link.clone()), ..only(Backend::Remote(link.connect()?)) }
        }
    })
}

/// One connected host.
struct Session {
    entry: HostEntry,
    /// Tells this session's pump from an earlier one for the same host.
    serial: u64,
    backend: Backend,
    state: ClientState,
    /// How many views show each thread; the timeline is released at zero.
    open: HashMap<ThreadId, usize>,
    host: Option<LocalHost>,
    link: Option<Arc<RemoteLink>>,
    /// Terminals the host kept for threads, until a view shows them.
    kept_terminals: HashMap<ThreadId, Vec<TermSession>>,
    was_connected: bool,
    /// The last measured round trip (remote hosts).
    latency: Option<Duration>,
    /// What this computer last told the host about its low-power mode.
    client_low_power: Option<bool>,
    /// Another computer's localhost ports served here (`orbit_net::forward`):
    /// what its preview pages open through. `None` for this computer.
    forwards: Option<Arc<Forwards>>,
    _pump: Task<()>,
    _ping: Option<Task<()>>,
}

/// A host's `orbitd` version ([`AppState::host_versions`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostVersion {
    pub id: String,
    pub label: String,
    pub version: String,
    /// The host the window shows.
    pub active: bool,
    /// It speaks another protocol: it must be updated to connect.
    pub needs_install: bool,
}

/// What the host switcher shows about one host.
#[derive(Clone, Debug, Default)]
pub struct HostSummary {
    /// `None` when this window has not connected to it.
    pub connection: Option<ConnectionStatus>,
    pub phase: Option<LinkPhase>,
    pub latency: Option<Duration>,
    /// Threads with a running turn, and threads waiting on the user.
    pub working: usize,
    pub waiting: usize,
}

pub struct AppState {
    active: Session,
    /// Connected hosts the window does not show now.
    parked: Vec<Session>,
    hosts: HostsFile,
    /// A host from `ORBIT_HOST`: shown, never saved.
    ephemeral: Option<String>,
    data_dir: PathBuf,
    tools: Tools,
    /// The window is closing: terminals stay running in the host.
    detaching: bool,
    /// Views of the host being left are closing: terminals stay too.
    switching: bool,
    /// Where each host's window was, for coming back to it.
    memories: HashMap<String, WindowMemory>,
    /// The outdated-host notice was shown for this host version.
    outdated_shown: Option<String>,
    next_serial: u64,
}

impl EventEmitter<AppEvent> for AppState {}

/// Round trips are measured this often on the host shown, and less often
/// on the others.
const PING_ACTIVE: Duration = Duration::from_secs(15);
const PING_PARKED: Duration = Duration::from_secs(60);

impl AppState {
    pub fn new(first: Connection, mut hosts: HostsFile, data_dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let ephemeral = hosts.get(&first.entry.id).is_none().then(|| first.entry.id.clone());
        if ephemeral.is_some() {
            hosts.hosts.push(first.entry.clone());
        }
        hosts.active = first.entry.id.clone();
        let active = Self::session(first, 1, cx);
        Self {
            active,
            parked: Vec::new(),
            hosts,
            ephemeral,
            data_dir,
            tools: Tools::default(),
            detaching: false,
            switching: false,
            memories: HashMap::new(),
            outdated_shown: None,
            next_serial: 2,
        }
    }

    fn session(connection: Connection, serial: u64, cx: &mut Context<Self>) -> Session {
        // The pump applies every update, so a remote reply can wait for the
        // events before it: what a command did is shown when it returns.
        if let Backend::Remote(client) = &connection.backend {
            client.order_replies(true);
        }
        let mut feed = connection.backend.feed();
        let pump = cx.spawn(async move |this, cx| {
            while let Some(batch) = feed.next_batch().await {
                if this.update(cx, |this, cx| this.deliver(serial, batch, cx)).is_err() {
                    break;
                }
            }
        });
        let ping = (!connection.entry.is_local()).then(|| Self::pinger(serial, cx));
        let forwards = match &connection.backend {
            Backend::Remote(client) if !connection.entry.is_local() => Some(Arc::new(Forwards::new(client.clone()))),
            _ => None,
        };
        Session {
            entry: connection.entry,
            serial,
            backend: connection.backend,
            state: ClientState::default(),
            open: HashMap::new(),
            host: connection.host,
            link: connection.link,
            kept_terminals: HashMap::new(),
            was_connected: false,
            latency: None,
            client_low_power: None,
            forwards,
            _pump: pump,
            _ping: ping,
        }
    }

    /// Measures a remote session's round trip now and then.
    fn pinger(serial: u64, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                let wait = match this.read_with(cx, |this, _| this.active.serial == serial) {
                    Ok(true) if first => Duration::from_secs(2),
                    Ok(true) => PING_ACTIVE,
                    Ok(false) => PING_PARKED,
                    Err(_) => return,
                };
                first = false;
                cx.background_executor().timer(wait).await;
                let Ok(Some(reply)) = this.update(cx, |this, _| {
                    this.find(serial)
                        .filter(|s| matches!(s.state.connection, Some(ConnectionStatus::Connected)))
                        .map(|s| s.backend.call(Command::Host(HostCommand::Ping)))
                }) else {
                    continue;
                };
                // A host that pauses its background work while a client is
                // in low-power mode learns this computer's state.
                let wants = this
                    .read_with(cx, |this, _| this.find(serial).is_some_and(|s| s.state.agent_prefs.prefs.power.pause_when_client_low_power))
                    .unwrap_or(false);
                if wants {
                    let low = cx.background_executor().spawn(async { orbit_core::power::read().low_power }).await;
                    let _ = this.update(cx, |this, _| {
                        if let Some(session) = this.find_mut(serial)
                            && session.client_low_power != Some(low)
                        {
                            session.client_low_power = Some(low);
                            session.backend.send(Command::AgentPrefs(AgentPrefsCommand::ClientLowPower { low }));
                        }
                    });
                }
                let started = Instant::now();
                let answered = reply.await.is_ok_and(|r| r.is_ok());
                let took = started.elapsed();
                let _ = this.update(cx, |this, cx| {
                    let Some(session) = this.find_mut(serial) else { return };
                    let next = answered.then_some(took);
                    // Re-render only for a change one would see.
                    let shown = |d: Option<Duration>| d.map(|d| d.as_millis() / 5);
                    if shown(session.latency) != shown(next) {
                        session.latency = next;
                        cx.notify();
                    }
                });
            }
        })
    }

    fn sessions(&self) -> impl Iterator<Item = &Session> {
        std::iter::once(&self.active).chain(&self.parked)
    }

    fn find(&self, serial: u64) -> Option<&Session> {
        self.sessions().find(|s| s.serial == serial)
    }

    fn find_mut(&mut self, serial: u64) -> Option<&mut Session> {
        std::iter::once(&mut self.active).chain(&mut self.parked).find(|s| s.serial == serial)
    }

    /// The shown host's forwarded ports, when it is another computer.
    pub fn forwards(&self) -> Option<&Arc<Forwards>> {
        self.active.forwards.as_ref()
    }

    /// This computer's background host, when the window shows it and the
    /// engine runs in one.
    pub fn host(&self) -> Option<&LocalHost> {
        self.active.host.as_ref()
    }

    /// The window is closing or Orbit quits: leave terminals running in the
    /// host (their panels close without closing them) and start no host.
    pub fn detach(&mut self) {
        self.detaching = true;
        for session in self.sessions() {
            if let Some(host) = &session.host {
                host.close();
            }
        }
    }

    /// The window's first engine runs in this process (no background host).
    pub fn runs_in_process(&self) -> bool {
        self.sessions().all(|s| matches!(s.backend, Backend::Local(_)))
    }

    /// Sends `command` to every connected host (holding them all while the
    /// window restarts).
    pub fn send_all(&self, command: Command) {
        for session in self.sessions() {
            session.backend.send(command.clone());
        }
    }

    /// Every host's backend, for shutting down at quit.
    pub fn backends(&self) -> Vec<Backend> {
        self.sessions().map(|s| s.backend.clone()).collect()
    }

    /// Views are closing without closing what they show on the host: the
    /// window closes, or it switches to another host. (Terminal panels no
    /// longer ask: they never close their terminals when they go.)
    #[allow(dead_code)]
    pub fn detaching(&self) -> bool {
        self.detaching || self.switching
    }

    /// The terminals the host kept for `thread`, once: the view that shows
    /// them takes them.
    pub fn take_kept_terminals(&mut self, thread: ThreadId) -> Vec<TermSession> {
        self.active.kept_terminals.remove(&thread).unwrap_or_default()
    }

    pub fn state(&self) -> &ClientState {
        &self.active.state
    }

    pub fn connection(&self) -> Option<&ConnectionStatus> {
        self.active.state.connection.as_ref()
    }

    /// The host lets this device read and triage its threads only (settle,
    /// snooze, wake, mark read): anything else it would refuse, so menus and
    /// drags leave it out.
    pub fn read_only(&self) -> bool {
        self.active.state.read_only
    }

    /// As if the host had said so in its Welcome.
    #[cfg(test)]
    pub(crate) fn set_read_only_for_test(&mut self, read_only: bool) {
        self.active.state.read_only = read_only;
    }

    // ── Hosts ────────────────────────────────────────────────────────────

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn tools(&self) -> &Tools {
        &self.tools
    }

    pub fn hosts(&self) -> &HostsFile {
        &self.hosts
    }

    /// The host the window shows.
    pub fn active_entry(&self) -> &HostEntry {
        &self.active.entry
    }

    /// The host came from `ORBIT_HOST` (not saved, not removable).
    pub fn is_ephemeral(&self, id: &str) -> bool {
        self.ephemeral.as_deref() == Some(id)
    }

    /// The `orbitd` version of every host this window reached through a
    /// link (SSH, WSL), the shown one first.
    pub fn host_versions(&self) -> Vec<HostVersion> {
        std::iter::once((&self.active, true))
            .chain(self.parked.iter().map(|s| (s, false)))
            .filter_map(|(session, active)| {
                let link = session.link.as_ref()?;
                let (version, needs_install) = match link.phase() {
                    orbit_net::remote::LinkPhase::Ready(info) => (info.version, false),
                    orbit_net::remote::LinkPhase::NeedsInstall(orbit_net::remote::Probe::Outdated(info)) => (info.version, true),
                    _ => return None,
                };
                Some(HostVersion { id: session.entry.id.clone(), label: session.entry.label(), version, active, needs_install })
            })
            .collect()
    }

    /// The shown host's SSH or WSL link.
    pub fn link(&self) -> Option<&Arc<RemoteLink>> {
        self.active.link.as_ref()
    }

    /// Whether the shown host ever delivered its state to this window.
    pub fn has_snapshot(&self) -> bool {
        self.active.was_connected
    }

    /// What the switcher shows for `id`.
    pub fn summary(&self, id: &str) -> HostSummary {
        let Some(session) = self.sessions().find(|s| s.entry.id == id) else { return HostSummary::default() };
        let working = session
            .state
            .threads
            .values()
            .filter(|t| !t.archived && crate::ui::Attention::of(t) == crate::ui::Attention::Working)
            .count();
        // An engine in this process has no connection to lose.
        let unset = if matches!(session.backend, Backend::Local(_)) { ConnectionStatus::Connected } else { ConnectionStatus::Connecting };
        HostSummary {
            connection: Some(session.state.connection.clone().unwrap_or(unset)),
            phase: session.link.as_ref().map(|l| l.phase()),
            latency: session.latency,
            working,
            waiting: crate::inbox::InboxView::waiting(&session.state),
        }
    }

    /// A host's state, shown or not (tests).
    #[cfg(test)]
    fn state_of(&self, id: &str) -> Option<&ClientState> {
        self.sessions().find(|s| s.entry.id == id).map(|s| &s.state)
    }

    fn save_hosts(&self) {
        let mut file = self.hosts.clone();
        if let Some(id) = &self.ephemeral {
            file.hosts.retain(|h| &h.id != id);
            if &file.active == id {
                file.active = LOCAL_ID.into();
            }
        }
        if let Err(err) = file.save(&self.data_dir) {
            log::warn!("couldn’t save the hosts: {err}");
        }
    }

    /// Adds a host (or replaces the one with its id) and saves the list.
    pub fn add_host(&mut self, entry: HostEntry, cx: &mut Context<Self>) -> String {
        let id = self.hosts.upsert(entry);
        self.save_hosts();
        cx.notify();
        id
    }

    /// Where this computer's engine runs (Windows: natively or in a WSL
    /// distro). Saved now; the window connects there when Orbit restarts.
    pub fn set_local_backend(&mut self, backend: orbit_net::remote::LocalBackend, cx: &mut Context<Self>) {
        self.hosts.local_backend = backend;
        self.save_hosts();
        cx.notify();
    }

    /// Renames a host ("" goes back to its default name).
    pub fn rename_host(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        let name = name.trim().to_owned();
        let Some(entry) = self.hosts.hosts.iter_mut().find(|h| h.id == id) else { return };
        entry.name = name.clone();
        for session in std::iter::once(&mut self.active).chain(&mut self.parked) {
            if session.entry.id == id {
                session.entry.name = name.clone();
            }
        }
        self.save_hosts();
        cx.notify();
    }

    /// Asks every connected host how busy it is and returns the one load
    /// balancing picks (`orbit_net::balance`), or `None`.
    pub fn least_busy(&self, cx: &mut Context<Self>) -> Task<Option<String>> {
        let asks: Vec<_> = self
            .sessions()
            .filter(|s| matches!(s.backend, Backend::Local(_)) || s.state.connection == Some(ConnectionStatus::Connected))
            .map(|s| {
                let weight = orbit_net::balance::Weight::from_key(&s.entry.balance);
                (s.entry.id.clone(), weight, s.backend.call(Command::Host(HostCommand::Resources)))
            })
            .collect();
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            let mut candidates = Vec::new();
            for (id, weight, reply) in asks {
                let answer = futures::FutureExt::fuse(reply);
                // A host that doesn't answer in time isn't picked.
                let timeout = futures::FutureExt::fuse(executor.timer(std::time::Duration::from_secs(3)));
                futures::pin_mut!(answer, timeout);
                let resources = futures::select! {
                    r = answer => match r { Ok(Ok(Reply::Host(HostReply::Resources(r)))) => Some(r), _ => None },
                    _ = timeout => None,
                };
                candidates.push(orbit_net::balance::Candidate { id, resources, weight });
            }
            orbit_net::balance::choose(&candidates)
        })
    }

    /// Sets how much load balancing uses a host.
    pub fn set_balance(&mut self, id: &str, weight: orbit_net::balance::Weight, cx: &mut Context<Self>) {
        let key = if weight == orbit_net::balance::Weight::Normal { String::new() } else { weight.key().to_owned() };
        let Some(entry) = self.hosts.hosts.iter_mut().find(|h| h.id == id) else { return };
        entry.balance = key.clone();
        for session in std::iter::once(&mut self.active).chain(&mut self.parked) {
            if session.entry.id == id {
                session.entry.balance = key.clone();
            }
        }
        self.save_hosts();
        cx.notify();
    }

    /// Sets a direct host's ordered routes and moves its connection to the
    /// best one now (see `orbit_net::routes`).
    pub fn set_routes(&mut self, id: &str, routes: Vec<String>, cx: &mut Context<Self>) {
        let Some(entry) = self.hosts.hosts.iter_mut().find(|h| h.id == id) else { return };
        entry.routes = routes.clone();
        for session in std::iter::once(&mut self.active).chain(&mut self.parked) {
            if session.entry.id == id {
                session.entry.routes = routes.clone();
                if let Backend::Remote(client) = &session.backend {
                    client.rebind();
                }
            }
        }
        self.save_hosts();
        cx.notify();
    }

    /// Forgets a host and closes its connection. Not the host shown
    /// (switch first), nor this computer.
    pub fn remove_host(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if id == self.active.entry.id || !self.hosts.remove(id) {
            return false;
        }
        if let Some(ix) = self.parked.iter().position(|s| s.entry.id == id) {
            self.parked.remove(ix).backend.shutdown();
        }
        self.memories.remove(id);
        self.save_hosts();
        cx.notify();
        true
    }

    /// Try the shown host again now: after the user fixed what its last
    /// failure asked for, or installed `orbitd`.
    pub fn retry(&self) {
        if let Some(link) = &self.active.link {
            link.retry();
        }
        if let Backend::Remote(client) = &self.active.backend {
            client.reconnect_now();
        }
    }

    /// Keeps where `id`'s window was, for [`Self::take_memory`].
    pub fn remember(&mut self, id: String, memory: WindowMemory) {
        self.memories.insert(id, memory);
    }

    pub fn take_memory(&mut self, id: &str) -> Option<WindowMemory> {
        self.memories.remove(id)
    }

    /// The window starts leaving the shown host: its views close next,
    /// without closing terminals. [`Self::activate`] follows.
    pub fn begin_switch(&mut self) {
        self.switching = true;
    }

    /// Shows host `id`: the one connected in the background, or a new
    /// connection. The host left stays connected in the background.
    pub fn activate(&mut self, id: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.switching = false;
        if id == self.active.entry.id {
            return Ok(());
        }
        let entry = self.hosts.get(id).cloned().ok_or("That host is no longer in the list.")?;
        let next = match self.parked.iter().position(|s| s.entry.id == id) {
            Some(ix) => self.parked.remove(ix),
            None => {
                let connection =
                    connect(&entry, &self.data_dir, &self.tools).map_err(|e| format!("Couldn’t connect to {}: {e}", entry.label()))?;
                let serial = self.next_serial;
                self.next_serial += 1;
                Self::session(connection, serial, cx)
            }
        };
        let mut left = std::mem::replace(&mut self.active, next);
        // The host left keeps no timeline open: its views are gone.
        for (thread, _) in left.open.drain() {
            left.state.drop_timeline(thread);
            left.state.cancel_fetch(thread);
            left.backend.send(Command::CloseThread { id: thread });
        }
        left.kept_terminals.clear();
        self.parked.push(left);
        self.hosts.active = id.to_owned();
        self.save_hosts();
        // As after a snapshot: settings, bots and teams are this host's now
        // (a host not reached yet sends its own when it connects).
        if self.active.was_connected {
            let state = &self.active.state;
            crate::settings::receive(state.settings.clone(), cx);
            crate::bots::receive(state.bots.clone(), state.guard.clone(), true, cx);
            crate::plugins::receive(&state.plugins, cx);
            self.fetch_kept_terminals(cx);
        }
        cx.emit(AppEvent::Teams);
        cx.notify();
        Ok(())
    }

    // ── Updates ──────────────────────────────────────────────────────────

    fn deliver(&mut self, serial: u64, batch: Vec<orbit_net::Update>, cx: &mut Context<Self>) {
        if self.active.serial == serial {
            self.apply(batch, cx);
            return;
        }
        let Some(session) = self.parked.iter_mut().find(|s| s.serial == serial) else { return };
        let changes = session.state.apply(batch);
        if changes.connection && matches!(session.state.connection, Some(ConnectionStatus::Connected)) {
            session.was_connected = true;
            if session.host.is_some() || session.link.is_some() {
                session.backend.send(Command::Host(HostCommand::AttachUi));
            }
        }
        // The switcher's counts and states.
        if changes.reset || changes.connection || !changes.threads.is_empty() || !changes.removed_threads.is_empty() {
            cx.notify();
        }
    }

    fn apply(&mut self, batch: Vec<orbit_net::Update>, cx: &mut Context<Self>) {
        let changes = self.active.state.apply(batch);
        if changes.is_empty() {
            return;
        }
        let shell = changes.affects_shell() || changes.reset;
        if changes.connection {
            self.on_connection(cx);
        }
        for &(term, sleeping) in &changes.sleeping_terminals {
            cx.emit(AppEvent::TerminalSleep { term, sleeping });
        }
        for &term in &changes.terminal_processes {
            if let Some(name) = self.active.state.terminal_processes.get(&term).cloned() {
                cx.emit(AppEvent::TerminalProcess { term, name });
            }
        }
        let state = &self.active.state;
        if changes.settings || changes.reset {
            crate::settings::receive(state.settings.clone(), cx);
        }
        if changes.bots || changes.guard || changes.reset {
            let bots = changes.bots.then(|| state.bots.clone()).flatten();
            let guard = changes.guard.then(|| state.guard.clone()).flatten();
            crate::bots::receive(bots, guard, changes.reset, cx);
        }
        if changes.plugins || changes.reset {
            crate::plugins::receive(&state.plugins, cx);
        }
        // A reset is a new snapshot: the published themes are asked for again.
        let themes = (changes.themes || changes.reset)
            .then(|| (changes.themes && !changes.reset).then(|| state.published_themes.clone()).flatten());
        for (plugin, title, body) in changes.plugin_notices {
            let name = state.plugins.plugin(&plugin).map(|p| p.name.clone()).unwrap_or(plugin);
            let title = if title.is_empty() { name } else { title };
            cx.emit(AppEvent::PluginNotice { title, body });
        }
        if changes.reset {
            // Everything was replaced: reload every timeline a view shows.
            let open: Vec<ThreadId> = self.active.open.keys().copied().collect();
            for thread in open {
                self.fetch_timeline(thread, cx);
            }
        }
        for thread in changes.loaded {
            cx.emit(AppEvent::Timeline { thread, changes: None });
        }
        for thread in changes.earlier {
            cx.emit(AppEvent::Earlier(thread));
        }
        for (thread, item_changes) in changes.timelines {
            cx.emit(AppEvent::Timeline { thread, changes: Some(item_changes) });
        }
        for thread in changes.usage {
            cx.emit(AppEvent::Usage(thread));
        }
        for thread in changes.workspace {
            cx.emit(AppEvent::Workspace(thread));
        }
        for root in changes.git {
            cx.emit(AppEvent::Git(root));
        }
        // Before their output, so a view can attach to a new run's terminal.
        for thread in changes.runs {
            cx.emit(AppEvent::Runs(thread));
        }
        for (term, data) in changes.terminals {
            cx.emit(AppEvent::TerminalOutput { term, data });
        }
        for (term, code) in changes.exited_terminals {
            cx.emit(AppEvent::TerminalExited { term, code });
        }
        for target in changes.drafts {
            cx.emit(AppEvent::Draft(target));
        }
        if changes.teams || changes.reset {
            cx.emit(AppEvent::Teams);
        }
        for clone in &changes.clones {
            cx.emit(AppEvent::Clone(clone.id));
        }
        if let Some(list) = themes {
            crate::host_themes::sync(self, list, cx);
        }
        if shell {
            cx.notify();
        }
    }

    // ── The background host ──────────────────────────────────────────────

    fn on_connection(&mut self, cx: &mut Context<Self>) {
        match &self.active.state.connection {
            Some(ConnectionStatus::Connected) => {
                if !self.active.state.waiting_to_sync.is_empty() {
                    self.send_waiting(cx);
                }
                if self.active.host.is_some() || self.active.link.is_some() {
                    self.send(Command::Host(HostCommand::AttachUi));
                }
                // A host from another build that still speaks this
                // protocol (an update that left it running): it restarts
                // into this build once nothing is working.
                if let Some(host) = &self.active.host
                    && let HostLink::Ready { version, .. } = host.link()
                    && version != env!("CARGO_PKG_VERSION")
                {
                    self.send(Command::Host(HostCommand::Restart { when: RestartWhen::WhenIdle }));
                }
                // Usage limits are read only while a window was in front
                // lately: say so again to this (possibly new) host. The
                // first connection is the window opening, in front.
                let reconnect = self.active.was_connected;
                if !reconnect || cx.active_window().is_some() {
                    self.send(Command::Usage(UsageCommand::Seen));
                }
                if std::mem::replace(&mut self.active.was_connected, true) {
                    cx.emit(AppEvent::Reconnected);
                } else if self.active.host.as_ref().is_some_and(LocalHost::found_running) {
                    self.tell_kept_work(cx);
                }
                self.fetch_kept_terminals(cx);
                self.fetch_provider_extras(cx);
            }
            Some(ConnectionStatus::Disconnected { .. }) => {
                if let Some(HostLink::Outdated { version, status, restart }) = self.active.host.as_ref().map(LocalHost::link)
                    && restart.is_none()
                    && self.outdated_shown.as_ref() != Some(&version)
                {
                    self.outdated_shown = Some(version.clone());
                    cx.emit(AppEvent::Host(HostNotice::Outdated { version, status }));
                }
            }
            _ => {}
        }
    }

    /// Provider instances' custom models, secret names and update checks
    /// are not in the snapshot: they are asked for on every connection
    /// (and by Settings when they are still missing). A broadcast that
    /// arrives before the answer is newer, and wins.
    pub(crate) fn fetch_provider_extras(&self, cx: &mut Context<Self>) {
        let serial = self.active.serial;
        let before = self.active.state.provider_extras.clone();
        let reply = self.call(Command::Providers(ProvidersCommand::State), cx);
        cx.spawn(async move |this, cx| {
            let Ok(Reply::Providers(ProvidersReply::State(state))) = reply.await else { return };
            let _ = this.update(cx, |this, cx| {
                let Some(session) = this.find_mut(serial) else { return };
                if session.state.provider_extras == before {
                    session.state.provider_extras = Some(*state);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// On the first connection to a host that was already running: what it
    /// kept doing while Orbit was closed.
    fn tell_kept_work(&self, cx: &mut Context<Self>) {
        let reply = self.call(Command::Host(HostCommand::Activity), cx);
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Host(HostReply::Activity(activity))) = reply.await
                && let Some(summary) = activity.summary()
            {
                let _ = this.update(cx, |_, cx| cx.emit(AppEvent::Host(HostNotice::KeptWorking(summary))));
            }
        })
        .detach();
    }

    fn fetch_kept_terminals(&self, cx: &mut Context<Self>) {
        let serial = self.active.serial;
        let reply = self.call(Command::Host(HostCommand::Terminals), cx);
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Host(HostReply::Terminals(sessions))) = reply.await {
                let _ = this.update(cx, |this, cx| {
                    if this.active.serial != serial {
                        return;
                    }
                    let mut kept: HashMap<ThreadId, Vec<TermSession>> = HashMap::new();
                    for session in sessions {
                        if let Some(thread) = session.thread {
                            kept.entry(thread).or_default().push(session);
                        }
                    }
                    this.active.kept_terminals = kept;
                    cx.emit(AppEvent::HostTerminals);
                });
            }
        })
        .detach();
    }

    // ── Timelines ────────────────────────────────────────────────────────

    /// A view starts showing `thread`. Loads its timeline on first use.
    pub fn retain_timeline(&mut self, thread: ThreadId, cx: &mut Context<Self>) {
        let count = self.active.open.entry(thread).or_default();
        *count += 1;
        if *count == 1 && self.active.state.timeline(thread).is_none() {
            self.fetch_timeline(thread, cx);
        } else if *count == 1 {
            self.mark_read(thread);
        }
    }

    /// A view stops showing `thread`.
    pub fn release_timeline(&mut self, thread: ThreadId) {
        if let Some(count) = self.active.open.get_mut(&thread) {
            *count -= 1;
            if *count == 0 {
                self.active.open.remove(&thread);
                self.active.state.drop_timeline(thread);
                self.active.state.cancel_fetch(thread);
                self.active.backend.send(Command::CloseThread { id: thread });
            }
        }
    }

    fn fetch_timeline(&mut self, thread: ThreadId, cx: &mut Context<Self>) {
        self.active.state.begin_fetch(thread);
        let serial = self.active.serial;
        // Only the newest turns: a long thread opens as fast as a short one,
        // and earlier turns are paged in as the reader scrolls up.
        let reply = self.active.backend.call(Command::OpenThreadTail { id: thread });
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |this, cx| {
                if this.active.serial != serial || !this.active.open.contains_key(&thread) {
                    return;
                }
                if let Ok(Ok(Reply::TimelinePage(page))) = result
                    && this.active.state.finish_fetch_page(thread, page)
                {
                    cx.emit(AppEvent::Timeline { thread, changes: None });
                }
            });
        })
        .detach();
    }

    /// Pages earlier turns of an open thread in, as far back as `reach`
    /// says. Resolves once the page is in (then [`AppEvent::Earlier`] has
    /// been emitted), or with why it could not be read. Nothing to do when
    /// the first turn is already in.
    pub fn load_earlier(&mut self, thread: ThreadId, reach: Reach, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let Some(before) = self.active.state.timeline(thread).and_then(|t| t.earlier()) else {
            return Task::ready(Ok(()));
        };
        self.active.state.begin_earlier(thread);
        let serial = self.active.serial;
        let reply = self.active.backend.call(Command::ReadEarlier { id: thread, before, reach });
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            this.update(cx, |this, cx| {
                if this.active.serial != serial || !this.active.open.contains_key(&thread) {
                    return Err("The thread was closed.".to_owned());
                }
                let page = match result {
                    Ok(Ok(Reply::TimelinePage(page))) => page,
                    Ok(Ok(_)) => {
                        this.active.state.cancel_earlier(thread);
                        return Err("The host answered with something else.".to_owned());
                    }
                    Ok(Err(message)) => {
                        this.active.state.cancel_earlier(thread);
                        return Err(message);
                    }
                    Err(_) => {
                        this.active.state.cancel_earlier(thread);
                        return Err("The engine stopped before it answered.".to_owned());
                    }
                };
                if this.active.state.finish_earlier(thread, page) {
                    cx.emit(AppEvent::Earlier(thread));
                }
                Ok(())
            })
            .unwrap_or_else(|_| Err("The app is closing.".to_owned()))
        })
    }

    fn mark_read(&self, thread: ThreadId) {
        if self.active.state.threads.get(&thread).is_some_and(|t| t.unread) {
            self.active.backend.send(Command::UpdateThread {
                id: thread,
                patch: ThreadPatch { unread: Some(false), ..Default::default() },
            });
        }
    }

    // ── Commands ─────────────────────────────────────────────────────────

    /// Runs a command on the shown host and resolves with its reply.
    pub fn call(&self, command: Command, cx: &mut Context<Self>) -> Task<Result<Reply, String>> {
        let reply = self.active.backend.call(command);
        cx.background_spawn(async move {
            reply.await.unwrap_or_else(|_| Err("The engine stopped before it answered.".into()))
        })
    }

    /// Runs a command whose only interesting result is failure; failures are
    /// shown as a notification in `window`.
    pub fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        // Settling, snoozing or pinning while the host is unreachable shows
        // at once and is sent when the connection is back.
        if let Command::UpdateThread { id, patch } = &command
            && self.offline()
            && ClientState::is_lifecycle_patch(patch)
        {
            self.active.state.queue_while_offline(*id, patch.clone());
            cx.notify();
            return;
        }
        let task = self.call(command, cx);
        let window_handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            if let Err(message) = task.await {
                let _ = window_handle.update(cx, |_, window, cx| {
                    use gpui_kit::component::WindowExt as _;
                    window.push_notification(crate::notify::error(message), cx);
                });
            }
        })
        .detach();
    }

    pub fn send(&self, command: Command) {
        self.active.backend.send(command);
    }

    /// Every host this window is connected to, the shown one first: its
    /// id, name and state (projects, their setup, the host's defaults).
    pub fn connected_hosts(&self) -> Vec<(String, String, &ClientState)> {
        self.sessions()
            .filter(|s| matches!(s.state.connection, Some(ConnectionStatus::Connected)) || s.serial == self.active.serial)
            .map(|s| (s.entry.id.clone(), s.entry.label().to_string(), &s.state))
            .collect()
    }

    /// Runs a command on host `id` (shown or connected in the background).
    pub fn call_on(&self, id: &str, command: Command, cx: &mut Context<Self>) -> Task<Result<Reply, String>> {
        let Some(session) = self.sessions().find(|s| s.entry.id == id) else {
            return Task::ready(Err("That machine is no longer connected.".into()));
        };
        let reply = session.backend.call(command);
        cx.background_spawn(async move { reply.await.unwrap_or_else(|_| Err("The engine stopped before it answered.".into())) })
    }

    /// The host the window shows is a remote one that can't be reached now.
    pub fn offline(&self) -> bool {
        matches!(self.active.backend, Backend::Remote(_)) && matches!(self.active.state.connection, Some(ConnectionStatus::Disconnected { .. }))
    }

    /// Sends what waited for the connection, in order.
    fn send_waiting(&mut self, cx: &mut Context<Self>) {
        for (id, patch) in self.active.state.take_waiting_to_sync() {
            let task = self.call(Command::UpdateThread { id, patch }, cx);
            cx.background_spawn(async move {
                if let Err(e) = task.await {
                    log::info!("a change made offline didn’t sync: {e}");
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// Debug builds: edits thread records in place, to show states the
    /// engine only reaches with a live agent (screenshots, visual checks).
    #[cfg(debug_assertions)]
    pub fn debug_edit_threads(&mut self, edit: impl FnOnce(&mut HashMap<ThreadId, Thread>), cx: &mut Context<Self>) {
        edit(&mut self.active.state.threads);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    //! Two hosts in one window: an engine here and one reached over the
    //! network, each in its own session.
    use std::time::{Duration, Instant};

    use gpui_kit::{AppContext as _, Entity, TestAppContext};
    use orbit_core::{EngineHandle, EngineOptions};
    use orbit_net::Backend;
    use orbit_net::remote::{HostEntry, HostsFile};
    use orbit_proto::*;

    use super::{AppState, Connection};

    fn engine(dir: &std::path::Path) -> EngineHandle {
        EngineHandle::start(EngineOptions { data_dir: dir.to_owned(), probe_providers: false }).unwrap()
    }

    /// Runs the app until `done` holds (the engines answer on their own
    /// threads).
    fn wait(cx: &mut TestAppContext, app: &Entity<AppState>, what: &str, done: impl Fn(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            cx.run_until_parked();
            if cx.read(|cx| done(app.read(cx))) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn call(cx: &mut TestAppContext, app: &Entity<AppState>, command: Command) -> Reply {
        let task = app.update(cx, |app, cx| app.call(command, cx));
        let result = std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot = result.clone();
        cx.spawn(async move |_| *slot.borrow_mut() = Some(task.await)).detach();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            cx.run_until_parked();
            if let Some(result) = result.borrow_mut().take() {
                return result.unwrap();
            }
            assert!(Instant::now() < deadline, "no reply");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn new_thread(cx: &mut TestAppContext, app: &Entity<AppState>, title: &str) -> ThreadId {
        let start = ThreadStart { title: title.into(), ..Default::default() };
        match call(cx, app, Command::StartThread(start)) {
            Reply::Thread(id) => id,
            other => panic!("{other:?}"),
        }
    }

    #[gpui_kit::test]
    fn the_window_switches_hosts_and_keeps_the_other_connected(cx: &mut TestAppContext) {
        // The engines and the client run on threads of their own.
        cx.executor().allow_parking();
        let (here, there, client) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let local = engine(here.path());
        let remote = engine(there.path());
        let endpoint = orbit_net::endpoint::start(remote.clone(), there.path(), "test").unwrap();
        let mut hosts = HostsFile::default();
        let other = hosts.upsert(HostEntry::url(&endpoint.info().url, &endpoint.info().token));
        let first = Connection { entry: HostEntry::local(), backend: Backend::Local(local.clone()), host: None, link: None, fallback: None };
        let data_dir = client.path().to_owned();
        let app = cx.new(|cx| AppState::new(first, hosts, data_dir, cx));
        let mine = new_thread(cx, &app, "here");
        wait(cx, &app, "the thread here", |a| a.state().threads.contains_key(&mine));
        app.update(cx, |app, cx| app.retain_timeline(mine, cx));

        // Show the other host: its threads, none of these.
        app.update(cx, |app, cx| {
            app.begin_switch();
            app.activate(&other, cx).unwrap();
        });
        assert!(!cx.read(|cx| app.read(cx).detaching()), "the switch is over");
        wait(cx, &app, "the other host to connect", |a| a.has_snapshot());
        assert_eq!(cx.read(|cx| app.read(cx).active_entry().id.clone()), other);
        assert!(cx.read(|cx| app.read(cx).state().threads.is_empty()), "the other host's threads only");
        let theirs = new_thread(cx, &app, "there");
        wait(cx, &app, "the thread there", |a| a.state().threads.contains_key(&theirs));
        // The saved list follows.
        assert_eq!(HostsFile::load(client.path()).active, other);

        // This computer stays connected in the background, its records
        // current, its timeline released.
        let renamed = ThreadPatch { title: Some("renamed here".into()), ..Default::default() };
        local.call(Command::UpdateThread { id: mine, patch: renamed }).recv().unwrap().unwrap();
        wait(cx, &app, "the background host's record to follow", |a| {
            a.state_of("local").and_then(|s| s.threads.get(&mine)).is_some_and(|t| t.title == "renamed here")
        });
        assert_eq!(cx.read(|cx| app.read(cx).summary("local").connection.clone()), Some(orbit_net::ConnectionStatus::Connected));

        // Back: this computer's threads, at once (no reconnect).
        app.update(cx, |app, cx| app.activate("local", cx).unwrap());
        cx.read(|cx| {
            let state = app.read(cx).state();
            assert!(state.threads.contains_key(&mine) && !state.threads.contains_key(&theirs));
            assert!(state.timeline(mine).is_none(), "a host left closes its timelines");
        });
        // Neither the shown host nor this computer can be removed; the
        // other can, which closes its connection.
        app.update(cx, |app, cx| {
            assert!(!app.remove_host("local", cx));
            assert!(app.remove_host(&other, cx));
            assert_eq!(app.summary(&other).connection, None);
        });
        assert_eq!(HostsFile::load(client.path()).hosts.len(), 1);
        for backend in cx.read(|cx| app.read(cx).backends()) {
            backend.shutdown();
        }
        endpoint.close();
        remote.shutdown();
    }

    #[gpui_kit::test]
    fn another_computers_localhost_opens_through_its_forward(cx: &mut TestAppContext) {
        use std::io::{Read, Write};
        cx.executor().allow_parking();
        let (here, there, client) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let remote = engine(there.path());
        let endpoint = orbit_net::endpoint::start(remote.clone(), there.path(), "test").unwrap();
        let mut hosts = HostsFile::default();
        let other = hosts.upsert(HostEntry::url(&endpoint.info().url, &endpoint.info().token));
        let local = engine(here.path());
        let first = Connection { entry: HostEntry::local(), backend: Backend::Local(local.clone()), host: None, link: None, fallback: None };
        let app = cx.new(|cx| AppState::new(first, hosts, client.path().to_owned(), cx));
        assert!(cx.read(|cx| app.read(cx).forwards().is_none()), "this computer's ports need no forward");
        app.update(cx, |app, cx| {
            app.begin_switch();
            app.activate(&other, cx).unwrap();
        });
        wait(cx, &app, "the other host to connect", |a| a.has_snapshot());
        let forwards = cx.read(|cx| app.read(cx).forwards().cloned()).expect("another computer's ports are forwarded");

        // A dev server on that host (this computer, in the test).
        let dev = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = dev.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut socket, _) = dev.accept().unwrap();
            let mut request = [0u8; 4];
            socket.read_exact(&mut request).unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\n\r\nhello from there").unwrap();
        });
        let route = crate::thread::browser::loopback_route(forwards.clone());
        let url = orbit_browser::Url::parse(&format!("http://localhost:{port}/app")).unwrap();
        let routed = route(&url).expect("a loopback address is routed");
        let local_port = forwards.local_port(port).unwrap();
        assert_eq!(routed.port(), Some(local_port));
        assert_eq!(routed.path(), "/app");
        assert!(route(&orbit_browser::Url::parse("https://example.com/").unwrap()).is_none());

        // The preview's request reaches the host's port; the app applies
        // the host's replies meanwhile.
        let fetch = std::thread::spawn(move || {
            let mut socket = std::net::TcpStream::connect(("127.0.0.1", local_port)).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            socket.write_all(b"GET ").unwrap();
            let mut body = String::new();
            socket.read_to_string(&mut body).unwrap();
            body
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        while !fetch.is_finished() {
            assert!(Instant::now() < deadline, "the forwarded request never finished");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(fetch.join().unwrap().ends_with("hello from there"));
        for backend in cx.read(|cx| app.read(cx).backends()) {
            backend.shutdown();
        }
        endpoint.close();
        remote.shutdown();
        local.shutdown();
    }
}
