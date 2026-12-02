//! [`OrbitCore`]: one app's connection to its paired hosts.
//!
//! The app makes one core at launch with its data folder, the cache key
//! from its secure storage and an observer. The core:
//!
//! * pairs with a host (code, nonces, the six digits both screens show,
//!   then a device token) and keeps the paired hosts, tokens sealed in the
//!   cache;
//! * connects to one host at a time; switching hosts closes the old
//!   connection and opens the new one on its cached state;
//! * reconnects with back-off (the client in `orbit-net` does), and stops
//!   while the app is in the background ([`OrbitCore::suspend`]): no
//!   polling, the connection comes back on [`OrbitCore::resume`];
//! * applies the host's updates to `orbit-net`'s [`ClientState`] and turns
//!   them into diffs of UI-shaped rows: the thread list, and each open
//!   timeline as a window the app reads on demand;
//! * writes the thread list and the last-opened timelines to the encrypted
//!   cache, so the next launch starts on them with no connection.
//!
//! Observer callbacks run on the core's own thread, never the main thread:
//! hop to it before touching the UI, and don't call the blocking methods
//! ([`OrbitCore::pair`], [`OrbitCore::ping`]) from a callback (they return
//! [`MobileError::WrongThread`]).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crossfire::{AsyncRx, mpsc};
use orbit_net::state::{ClientState, ItemChange};
use orbit_net::{ConnectionStatus, RemoteClient, Update};
use orbit_proto::{Command, HostCommand, Reach, Reply, ThreadId};
use serde::{Deserialize, Serialize};

use crate::cache::{self, Cache};
use crate::model::*;

/// How often changed state is written to the cache.
const FLUSH_EVERY: Duration = Duration::from_secs(2);
/// How long `ping` waits.
const PING_TIMEOUT: Duration = Duration::from_secs(10);

/// What the app hears from the core. Called on the core's thread.
#[uniffi::export(with_foreign)]
pub trait CoreObserver: Send + Sync {
    fn connection_changed(&self, state: ConnectionState);
    fn threads_changed(&self, diff: ThreadListDiff);
    fn timeline_changed(&self, diff: TimelineDiff);
}

/// Told the digits to show while the person at the host decides.
#[uniffi::export(with_foreign)]
pub trait PairingListener: Send + Sync {
    fn verify(&self, digits: String);
}

/// The address and code an `orbit://pair` link carries.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairLink {
    pub address: String,
    pub code: String,
}

/// Reads an `orbit://pair?host=…&code=…` link (a scanned QR code or an
/// opened app link).
#[uniffi::export]
pub fn parse_pair_link(text: String) -> Option<PairLink> {
    orbit_net::share::parse_pair_link(&text).map(|(address, code)| PairLink { address, code })
}

/// A fresh random key for the cache, for the app to keep in its secure
/// storage on first launch.
#[uniffi::export]
pub fn new_cache_key() -> Vec<u8> {
    let mut key = vec![0u8; 32];
    getrandom::fill(&mut key).expect("system randomness");
    key
}

/// The address to connect to, from what the user typed: `host`,
/// `host:port` or a full `ws://host:port/`.
pub fn normalize_address(text: &str) -> Result<String, MobileError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(MobileError::invalid("Enter the host’s address."));
    }
    let rest = match text.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("ws") => rest,
        Some((scheme, _)) => {
            return Err(MobileError::invalid(format!(
                "Orbit connects over ws://, not {scheme}://. Use the address Settings › Hosts › Share shows."
            )));
        }
        None => text,
    };
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() || authority.contains(char::is_whitespace) {
        return Err(MobileError::invalid("That isn’t a host address."));
    }
    let has_port = match authority.rsplit_once(':') {
        // An IPv6 address without a port ends in `]`.
        Some((_, port)) => !port.ends_with(']') && port.parse::<u16>().is_ok(),
        None => false,
    };
    let authority = if has_port { authority.to_owned() } else { format!("{authority}:{}", orbit_net::DEFAULT_PORT) };
    Ok(format!("ws://{authority}/"))
}

#[derive(uniffi::Object)]
pub struct OrbitCore {
    /// Dropped with the core, from the app's thread: tasks stop with it.
    runtime: Option<tokio::runtime::Runtime>,
    inner: Arc<Inner>,
}

struct Inner {
    handle: tokio::runtime::Handle,
    cache: Mutex<Cache>,
    observer: Arc<dyn CoreObserver>,
    shared: Mutex<Shared>,
}

#[derive(Default)]
struct Shared {
    host: Option<HostRecord>,
    client: Option<RemoteClient>,
    /// Bumped whenever the connection is replaced: work for an older one
    /// stops.
    serial: u64,
    view: View,
}

/// The cached thread list.
#[derive(Default, Serialize, Deserialize)]
struct CachedList {
    projects: Vec<ProjectRow>,
    threads: Vec<ThreadRow>,
}

#[derive(Default)]
struct View {
    state: ClientState,
    rows: HashMap<u64, ThreadRow>,
    projects: Vec<ProjectRow>,
    /// The rows came from the cache and the host has not sent its own yet.
    from_cache: bool,
    /// Timelines the app shows.
    open: HashSet<ThreadId>,
    /// Cached rows of open timelines not loaded from the host yet.
    cached: HashMap<u64, Vec<TimelineRow>>,
    dirty_list: bool,
    dirty_timelines: HashSet<ThreadId>,
    last_flush: Option<Instant>,
}

/// What a batch produced for the observer, sent once the lock is released.
#[derive(Default)]
struct Out {
    connection: Option<ConnectionState>,
    threads: Option<ThreadListDiff>,
    timelines: Vec<TimelineDiff>,
}

impl Out {
    fn emit(self, observer: &dyn CoreObserver) {
        if let Some(state) = self.connection {
            observer.connection_changed(state);
        }
        if let Some(diff) = self.threads {
            observer.threads_changed(diff);
        }
        for diff in self.timelines {
            observer.timeline_changed(diff);
        }
    }
}

fn now_ms() -> u64 {
    orbit_proto::now_ms()
}

fn not_on_core_thread() -> Result<(), MobileError> {
    match tokio::runtime::Handle::try_current() {
        Ok(_) => Err(MobileError::WrongThread),
        Err(_) => Ok(()),
    }
}

#[uniffi::export]
impl OrbitCore {
    /// Opens the core on `data_dir` (the app's private folder) with the
    /// 32-byte `cache_key` from the Keychain or Keystore.
    #[uniffi::constructor]
    pub fn new(data_dir: String, cache_key: Vec<u8>, observer: Arc<dyn CoreObserver>) -> Result<Arc<Self>, MobileError> {
        let cache = Cache::open(&PathBuf::from(data_dir), &cache_key)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("orbit-mobile")
            .enable_all()
            .build()
            .map_err(|e| MobileError::Storage { message: e.to_string() })?;
        let inner = Arc::new(Inner {
            handle: runtime.handle().clone(),
            cache: Mutex::new(cache),
            observer,
            shared: Mutex::new(Shared::default()),
        });
        Ok(Arc::new(Self { runtime: Some(runtime), inner }))
    }

    // ── Hosts ────────────────────────────────────────────────────────────

    /// The paired hosts, most recently connected first.
    pub fn hosts(&self) -> Vec<HostInfo> {
        let mut hosts: Vec<HostInfo> = self.inner.records().into_iter().map(|r| r.info).collect();
        hosts.sort_by(|a, b| b.last_connected_ms.cmp(&a.last_connected_ms).then(a.name.cmp(&b.name)));
        hosts
    }

    /// Pairs with a host: `address_or_link` is an `orbit://pair` link (then
    /// `code` may be empty) or an address with the code typed beside it.
    /// Blocks until the person at the host allows or refuses this device
    /// (up to three minutes); `listener` hears the digits to show
    /// meanwhile. Saves the host and returns it; it is not connected yet.
    pub fn pair(
        &self,
        address_or_link: String,
        code: String,
        device_name: String,
        listener: Arc<dyn PairingListener>,
    ) -> Result<HostInfo, MobileError> {
        not_on_core_thread()?;
        let (address, code) = match orbit_net::share::parse_pair_link(&address_or_link) {
            Some((address, link_code)) => (address, if code.trim().is_empty() { link_code } else { code }),
            None => (address_or_link, code),
        };
        // A pairing link's address pins the host's key (`#key=…`): keep it
        // through normalizing.
        let address = match address.split_once("#key=") {
            Some((base, key)) => orbit_net::noise::with_key(&normalize_address(base)?, key),
            None => normalize_address(&address)?,
        };
        if !orbit_net::share::looks_like_code(&code) {
            return Err(MobileError::invalid("The code is eight letters and digits, like ABCD-EFGH, as the host shows it."));
        }
        let device = if device_name.trim().is_empty() { "Phone".to_owned() } else { device_name };
        let paired = orbit_net::share::pair(&address, &code, &device, |digits| listener.verify(digits)).map_err(MobileError::host)?;
        let token = paired.token;
        // The address with the host's key pinned: what to connect to from now on.
        let address = paired.url;
        let id = orbit_net::share::random_hex(8).map_err(|e| MobileError::Storage { message: e.to_string() })?;
        let now = now_ms();
        let info = HostInfo { id: id.clone(), name: host_label(&address), address, paired_ms: now, last_connected_ms: 0 };
        self.inner.cache().put_host(&id, &HostRecord { info: info.clone(), token })?;
        Ok(info)
    }

    /// Adds a host with a token obtained elsewhere (tests, a desktop that
    /// hands this device a token). Returns it; not connected yet.
    pub fn add_host(&self, address: String, token: String, name: String) -> Result<HostInfo, MobileError> {
        let address = normalize_address(&address)?;
        if token.trim().is_empty() {
            return Err(MobileError::invalid("The token is empty."));
        }
        let id = orbit_net::share::random_hex(8).map_err(|e| MobileError::Storage { message: e.to_string() })?;
        let name = if name.trim().is_empty() { host_label(&address) } else { name.trim().to_owned() };
        let info = HostInfo { id: id.clone(), name, address, paired_ms: now_ms(), last_connected_ms: 0 };
        self.inner.cache().put_host(&id, &HostRecord { info: info.clone(), token: token.trim().to_owned() })?;
        Ok(info)
    }

    pub fn rename_host(&self, host_id: String, name: String) -> Result<(), MobileError> {
        let mut record = self.inner.record(&host_id).ok_or(MobileError::UnknownHost)?;
        record.info.name = name.trim().to_owned();
        self.inner.cache().put_host(&host_id, &record)?;
        if let Some(current) = self.inner.lock().host.as_mut().filter(|h| h.info.id == host_id) {
            current.info.name = record.info.name;
        }
        Ok(())
    }

    /// Forgets a host on this device, with everything cached for it; when
    /// it is the connected one, disconnects first. (Revoking the device on
    /// the host is done there, in Settings › Hosts › Share.)
    pub fn remove_host(&self, host_id: String) -> Result<(), MobileError> {
        let current = self.inner.lock().host.as_ref().is_some_and(|h| h.info.id == host_id);
        if current {
            self.disconnect();
        }
        self.inner.cache().remove_host(&host_id)?;
        Ok(())
    }

    // ── The connection ───────────────────────────────────────────────────

    /// Connects to `host_id`, replacing any other connection. The cached
    /// thread list is sent at once (`from_cache`), then the host's own.
    pub fn connect(&self, host_id: String) -> Result<(), MobileError> {
        let record = self.inner.record(&host_id).ok_or(MobileError::UnknownHost)?;
        self.inner.flush(true);
        let out = {
            let mut shared = self.inner.lock();
            if let Some(client) = shared.client.take() {
                client.close();
            }
            shared.serial += 1;
            shared.host = Some(record.clone());
            shared.view = View::default();
            let mut out = Out::default();
            if let Ok(Some(list)) = self.inner.cache().get::<CachedList>(&host_id, "threads", "") {
                shared.view.from_cache = true;
                shared.view.projects = list.projects.clone();
                shared.view.rows = list.threads.iter().map(|r| (r.id, r.clone())).collect();
                let mut threads = list.threads;
                sort_rows(&mut threads);
                out.threads = Some(ThreadListDiff { reset: true, upserted: threads, removed: vec![], projects: Some(list.projects), from_cache: true });
            }
            self.inner.start_client(&mut shared, &record);
            out.connection = Some(connection_state(&shared));
            out
        };
        out.emit(self.inner.observer.as_ref());
        Ok(())
    }

    /// Closes the connection and forgets the selected host's live state.
    pub fn disconnect(&self) {
        self.inner.flush(true);
        let state = {
            let mut shared = self.inner.lock();
            if let Some(client) = shared.client.take() {
                client.close();
            }
            shared.serial += 1;
            shared.host = None;
            shared.view = View::default();
            connection_state(&shared)
        };
        self.inner.observer.connection_changed(state);
    }

    /// The app went to the background: write the cache and close the
    /// connection (no polling while away). The state stays for `resume`.
    pub fn suspend(&self) {
        self.inner.flush(true);
        let state = {
            let mut shared = self.inner.lock();
            let Some(client) = shared.client.take() else { return };
            client.close();
            shared.serial += 1;
            connection_state(&shared)
        };
        self.inner.observer.connection_changed(state);
    }

    /// The app is in the foreground again: reconnect to the selected host.
    pub fn resume(&self) {
        let state = {
            let mut shared = self.inner.lock();
            let Some(record) = shared.host.clone() else { return };
            if shared.client.is_some() {
                return;
            }
            shared.serial += 1;
            self.inner.start_client(&mut shared, &record);
            connection_state(&shared)
        };
        self.inner.observer.connection_changed(state);
    }

    /// While disconnected, try now instead of after the back-off.
    pub fn reconnect_now(&self) {
        if let Some(client) = &self.inner.lock().client {
            client.reconnect_now();
        }
    }

    pub fn connection(&self) -> ConnectionState {
        connection_state(&self.inner.lock())
    }

    /// The round trip to the host in milliseconds. Blocks (up to ten
    /// seconds).
    pub fn ping(&self) -> Result<u64, MobileError> {
        not_on_core_thread()?;
        let reply = {
            let shared = self.inner.lock();
            let client = shared.client.as_ref().ok_or_else(|| MobileError::host("Not connected to a host."))?;
            client.call(Command::Host(HostCommand::Ping))
        };
        let started = Instant::now();
        let result = self.inner.handle.block_on(async { tokio::time::timeout(PING_TIMEOUT, reply).await });
        match result {
            Ok(Ok(Ok(_))) => Ok(started.elapsed().as_millis() as u64),
            Ok(Ok(Err(message))) => Err(MobileError::host(message)),
            Ok(Err(_)) => Err(MobileError::host("The connection closed before the host answered.")),
            Err(_) => Err(MobileError::host("The host didn’t answer in time.")),
        }
    }

    // ── Snapshots ────────────────────────────────────────────────────────

    /// The thread list as it is now (the diffs keep it current).
    pub fn thread_list(&self) -> ThreadList {
        let shared = self.inner.lock();
        let mut threads: Vec<ThreadRow> = shared.view.rows.values().cloned().collect();
        sort_rows(&mut threads);
        ThreadList { projects: shared.view.projects.clone(), threads, from_cache: shared.view.from_cache }
    }

    /// Starts showing a thread's timeline: its cached rows arrive at once
    /// (when there are any), then the host's newest turns as a reset, then
    /// changes as they happen.
    pub fn open_timeline(&self, thread: u64) {
        let out = {
            let mut shared = self.inner.lock();
            let id = ThreadId(thread);
            if !shared.view.open.insert(id) {
                return;
            }
            let host = shared.host.as_ref().map(|h| h.info.id.clone());
            let mut out = Out::default();
            if let Some(host) = host
                && let Ok(Some(rows)) = self.inner.cache().get::<Vec<TimelineRow>>(&host, "timeline", &thread.to_string())
            {
                let total = rows.len() as u32;
                shared.view.cached.insert(thread, rows);
                out.timelines.push(TimelineDiff { thread, reset: true, total, has_earlier: true, changes: vec![], from_cache: true });
            }
            if shared.client.is_some() {
                self.inner.fetch(&mut shared, id);
            }
            out
        };
        out.emit(self.inner.observer.as_ref());
    }

    /// Stops showing a thread's timeline.
    pub fn close_timeline(&self, thread: u64) {
        let mut shared = self.inner.lock();
        let id = ThreadId(thread);
        if !shared.view.open.remove(&id) {
            return;
        }
        shared.view.cached.remove(&thread);
        shared.view.state.drop_timeline(id);
        shared.view.state.cancel_fetch(id);
        if let Some(client) = &shared.client {
            drop(client.call(Command::CloseThread { id }));
        }
    }

    /// `count` rows of an open timeline from `start` (the visible window).
    pub fn timeline_rows(&self, thread: u64, start: u32, count: u32) -> Vec<TimelineRow> {
        let shared = self.inner.lock();
        let range = |len: usize| {
            let start = (start as usize).min(len);
            start..(start + count as usize).min(len)
        };
        if let Some(timeline) = shared.view.state.timeline(ThreadId(thread)) {
            let items = timeline.items();
            return items[range(items.len())].iter().map(TimelineRow::from).collect();
        }
        match shared.view.cached.get(&thread) {
            Some(rows) => rows[range(rows.len())].to_vec(),
            None => Vec::new(),
        }
    }

    /// Reads a page of earlier turns of an open timeline; a reset follows
    /// once it is in.
    pub fn load_earlier(&self, thread: u64) {
        let mut shared = self.inner.lock();
        let id = ThreadId(thread);
        let Some(before) = shared.view.state.timeline(id).and_then(|t| t.earlier()) else { return };
        if shared.view.state.paging_earlier(id) {
            return;
        }
        let Some(client) = shared.client.clone() else { return };
        shared.view.state.begin_earlier(id);
        let reply = client.call(Command::ReadEarlier { id, before, reach: Reach::Page });
        let serial = shared.serial;
        let inner = self.inner.clone();
        self.inner.handle.spawn(async move {
            let result = reply.await;
            let diff = {
                let mut shared = inner.lock();
                if shared.serial != serial || !shared.view.open.contains(&id) {
                    return;
                }
                match result {
                    Ok(Ok(Reply::TimelinePage(page))) => {
                        if shared.view.state.finish_earlier(id, page) {
                            Some(reset_diff(&shared.view, id))
                        } else {
                            None
                        }
                    }
                    _ => {
                        shared.view.state.cancel_earlier(id);
                        None
                    }
                }
            };
            if let Some(diff) = diff {
                inner.observer.timeline_changed(diff);
            }
        });
    }
}

impl Drop for OrbitCore {
    fn drop(&mut self) {
        self.inner.flush(true);
        if let Some(client) = self.inner.lock().client.take() {
            client.close();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
    }
}

/// A short name for a host from its address: its IP or name.
fn host_label(address: &str) -> String {
    let rest = address.strip_prefix("ws://").unwrap_or(address);
    let authority = rest.split('/').next().unwrap_or(rest);
    match authority.rsplit_once(':') {
        Some((host, _)) if !host.is_empty() => host.trim_matches(['[', ']']).to_owned(),
        _ => authority.to_owned(),
    }
}

fn connection_state(shared: &Shared) -> ConnectionState {
    let host_id = shared.host.as_ref().map(|h| h.info.id.clone());
    if shared.client.is_none() {
        return ConnectionState { host_id, phase: ConnectionPhase::Offline, reason: String::new() };
    }
    let (phase, reason) = match &shared.view.state.connection {
        None | Some(ConnectionStatus::Connecting) => (ConnectionPhase::Connecting, String::new()),
        Some(ConnectionStatus::Connected) => (ConnectionPhase::Connected, String::new()),
        Some(ConnectionStatus::Disconnected { reason }) => (ConnectionPhase::Disconnected, reason.clone()),
    };
    ConnectionState { host_id, phase, reason }
}

fn reset_diff(view: &View, thread: ThreadId) -> TimelineDiff {
    let (total, has_earlier) = match view.state.timeline(thread) {
        Some(t) => (t.items().len() as u32, t.earlier().is_some()),
        None => (0, false),
    };
    TimelineDiff { thread: thread.0, reset: true, total, has_earlier, changes: vec![], from_cache: false }
}

/// A batch's item changes as row changes, or `None` when they can't be
/// replayed in order from the final state (a removal, or an insert before
/// the end): then the app resets the timeline.
fn incremental(view: &View, thread: ThreadId, changes: &[ItemChange]) -> Option<TimelineDiff> {
    let timeline = view.state.timeline(thread)?;
    let items = timeline.items();
    let inserts = changes.iter().filter(|c| matches!(c, ItemChange::Inserted(_))).count();
    let mut len = items.len().checked_sub(inserts)?;
    let mut out = Vec::with_capacity(changes.len());
    for change in changes {
        match *change {
            ItemChange::Inserted(ix) if ix == len => {
                len += 1;
                out.push(RowChange { kind: ChangeKind::Inserted, index: ix as u32, row: Some(TimelineRow::from(&items[ix])) });
            }
            ItemChange::Updated(ix) if ix < len => {
                // Collapse a run of updates to one row (streaming deltas).
                if let Some(last) = out.last()
                    && last.kind == ChangeKind::Updated
                    && last.index == ix as u32
                {
                    continue;
                }
                out.push(RowChange { kind: ChangeKind::Updated, index: ix as u32, row: Some(TimelineRow::from(&items[ix])) });
            }
            _ => return None,
        }
    }
    Some(TimelineDiff {
        thread: thread.0,
        reset: false,
        total: items.len() as u32,
        has_earlier: timeline.earlier().is_some(),
        changes: out,
        from_cache: false,
    })
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn records(&self) -> Vec<HostRecord> {
        self.cache().hosts::<HostRecord>().unwrap_or_default()
    }

    fn record(&self, id: &str) -> Option<HostRecord> {
        self.records().into_iter().find(|r| r.info.id == id)
    }

    /// Opens a client for `record` and starts pumping its updates. Bump
    /// `serial` first.
    fn start_client(self: &Arc<Self>, shared: &mut Shared, record: &HostRecord) {
        shared.view.state.connection = None;
        let client = match RemoteClient::connect(record.info.address.clone(), record.token.clone()) {
            Ok(client) => client,
            Err(err) => {
                shared.view.state.connection = Some(ConnectionStatus::Disconnected { reason: err.to_string() });
                return;
            }
        };
        // Replies come after the events they caused, so a fetched page is
        // installed in order with the stream.
        client.order_replies(true);
        let Some(updates) = client.updates() else { return };
        shared.client = Some(client);
        let serial = shared.serial;
        let inner = self.clone();
        self.handle.spawn(async move { inner.pump(serial, updates).await });
    }

    async fn pump(self: Arc<Self>, serial: u64, updates: AsyncRx<mpsc::List<Update>>) {
        let mut tick = tokio::time::interval(FLUSH_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                first = updates.recv() => {
                    let Ok(first) = first else { break };
                    let mut batch = vec![first];
                    while let Ok(update) = updates.try_recv() {
                        batch.push(update);
                    }
                    let out = {
                        let mut shared = self.lock();
                        if shared.serial != serial {
                            break;
                        }
                        self.apply(&mut shared, batch)
                    };
                    out.emit(self.observer.as_ref());
                }
                _ = tick.tick() => self.flush(false),
            }
        }
    }

    /// Applies a batch and works out what the app needs to hear.
    fn apply(self: &Arc<Self>, shared: &mut Shared, batch: Vec<Update>) -> Out {
        let changes = shared.view.state.apply(batch);
        let mut out = Out::default();
        if changes.connection {
            out.connection = Some(connection_state(shared));
            if matches!(shared.view.state.connection, Some(ConnectionStatus::Connected))
                && let Some(host) = shared.host.as_mut()
            {
                host.info.last_connected_ms = now_ms();
                let _ = self.cache().put_host(&host.info.id, host);
            }
        }
        if changes.reset || changes.projects || !changes.threads.is_empty() || !changes.removed_threads.is_empty() {
            out.threads = self.thread_diff(&mut shared.view, changes.reset);
        }
        if changes.reset {
            // Timelines were dropped with the old state: fetch them again.
            let open: Vec<ThreadId> = shared.view.open.iter().copied().collect();
            for thread in open {
                self.fetch(shared, thread);
            }
        }
        let view = &mut shared.view;
        for &thread in changes.loaded.iter().chain(&changes.earlier) {
            if view.open.contains(&thread) {
                view.cached.remove(&thread.0);
                view.dirty_timelines.insert(thread);
                out.timelines.push(reset_diff(view, thread));
            }
        }
        for (thread, items) in &changes.timelines {
            if !view.open.contains(thread) || changes.loaded.contains(thread) || changes.earlier.contains(thread) {
                continue;
            }
            view.dirty_timelines.insert(*thread);
            out.timelines.push(incremental(view, *thread, items).unwrap_or_else(|| reset_diff(view, *thread)));
        }
        out
    }

    /// The thread list's diff against what the app has.
    fn thread_diff(&self, view: &mut View, reset: bool) -> Option<ThreadListDiff> {
        let now = now_ms();
        let fresh: HashMap<u64, ThreadRow> = view
            .state
            .threads
            .values()
            .filter_map(|t| ThreadRow::of(t, view.state.live.get(&t.id), now))
            .map(|r| (r.id, r))
            .collect();
        let projects: Vec<ProjectRow> = {
            let mut projects: Vec<_> = view.state.projects.iter().collect();
            projects.sort_by_key(|p| (p.order, p.id.0));
            projects.into_iter().map(ProjectRow::from).collect()
        };
        let projects_changed = projects != view.projects;
        let was_cached = view.from_cache;
        view.from_cache = false;
        view.dirty_list = true;
        if reset || was_cached {
            let mut rows: Vec<ThreadRow> = fresh.values().cloned().collect();
            sort_rows(&mut rows);
            view.rows = fresh;
            view.projects = projects.clone();
            return Some(ThreadListDiff { reset: true, upserted: rows, removed: vec![], projects: Some(projects), from_cache: false });
        }
        let mut upserted: Vec<ThreadRow> = fresh.values().filter(|r| view.rows.get(&r.id) != Some(*r)).cloned().collect();
        let mut removed: Vec<u64> = view.rows.keys().filter(|id| !fresh.contains_key(id)).copied().collect();
        sort_rows(&mut upserted);
        removed.sort_unstable();
        view.rows = fresh;
        if projects_changed {
            view.projects = projects.clone();
        }
        if upserted.is_empty() && removed.is_empty() && !projects_changed {
            view.dirty_list = false;
            return None;
        }
        Some(ThreadListDiff { reset: false, upserted, removed, projects: projects_changed.then_some(projects), from_cache: false })
    }

    /// Asks the host for a thread's newest turns.
    fn fetch(self: &Arc<Self>, shared: &mut Shared, thread: ThreadId) {
        let Some(client) = shared.client.clone() else { return };
        shared.view.state.begin_fetch(thread);
        let reply = client.call(Command::OpenThreadTail { id: thread });
        let serial = shared.serial;
        let inner = self.clone();
        self.handle.spawn(async move {
            let result = reply.await;
            let diff = {
                let mut shared = inner.lock();
                if shared.serial != serial || !shared.view.open.contains(&thread) {
                    return;
                }
                match result {
                    Ok(Ok(Reply::TimelinePage(page))) => {
                        if shared.view.state.finish_fetch_page(thread, page) {
                            shared.view.cached.remove(&thread.0);
                            shared.view.dirty_timelines.insert(thread);
                            Some(reset_diff(&shared.view, thread))
                        } else {
                            None
                        }
                    }
                    other => {
                        log::warn!("opening thread {thread:?} failed: {other:?}");
                        shared.view.state.cancel_fetch(thread);
                        None
                    }
                }
            };
            if let Some(diff) = diff {
                inner.observer.timeline_changed(diff);
            }
        });
    }

    /// Writes what changed to the cache: at most every [`FLUSH_EVERY`],
    /// or now with `force`.
    fn flush(&self, force: bool) {
        let (host, list, timelines) = {
            let mut shared = self.lock();
            let Some(host) = shared.host.as_ref().map(|h| h.info.id.clone()) else { return };
            let view = &mut shared.view;
            if !force && view.last_flush.is_some_and(|t| t.elapsed() < FLUSH_EVERY) {
                return;
            }
            view.last_flush = Some(Instant::now());
            let list = std::mem::take(&mut view.dirty_list).then(|| {
                let mut threads: Vec<ThreadRow> = view.rows.values().cloned().collect();
                sort_rows(&mut threads);
                CachedList { projects: view.projects.clone(), threads }
            });
            let timelines: Vec<(ThreadId, Vec<TimelineRow>)> = std::mem::take(&mut view.dirty_timelines)
                .into_iter()
                .filter_map(|thread| {
                    let items = view.state.timeline(thread)?.items();
                    let from = items.len().saturating_sub(cache::KEEP_ROWS);
                    Some((thread, items[from..].iter().map(TimelineRow::from).collect()))
                })
                .collect();
            (host, list, timelines)
        };
        let cache = self.cache();
        if let Some(list) = list
            && let Err(err) = cache.put(&host, "threads", "", &list)
        {
            log::warn!("caching the thread list: {err}");
        }
        for (thread, rows) in &timelines {
            if let Err(err) = cache.put(&host, "timeline", &thread.0.to_string(), rows) {
                log::warn!("caching a timeline: {err}");
            }
        }
        if !timelines.is_empty() {
            let _ = cache.trim(&host, "timeline", cache::KEEP_TIMELINES);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_completed() {
        assert_eq!(normalize_address("100.64.0.2").unwrap(), "ws://100.64.0.2:7840/");
        assert_eq!(normalize_address(" 192.168.1.4:9000 ").unwrap(), "ws://192.168.1.4:9000/");
        assert_eq!(normalize_address("ws://box.tail1234.ts.net:7840/").unwrap(), "ws://box.tail1234.ts.net:7840/");
        assert_eq!(normalize_address("[fd7a::1]").unwrap(), "ws://[fd7a::1]:7840/");
        assert_eq!(normalize_address("[fd7a::1]:81").unwrap(), "ws://[fd7a::1]:81/");
        assert!(normalize_address("https://box").unwrap_err().to_string().contains("ws://"));
        assert!(normalize_address("").is_err());
        assert_eq!(host_label("ws://[fd7a::1]:81/"), "fd7a::1");
        assert_eq!(host_label("ws://box:7840/"), "box");
    }

    #[test]
    fn links_parse_through_the_export() {
        let link = orbit_net::share::pair_link("ws://10.0.0.2:7840/", "ABCD-EFGH", "");
        assert_eq!(parse_pair_link(link), Some(PairLink { address: "ws://10.0.0.2:7840/".into(), code: "ABCD-EFGH".into() }));
        assert_eq!(new_cache_key().len(), 32);
    }
}
