//! [`OrbitCore`]: one app's connection to its paired hosts.
//!
//! The app makes one core at launch with its data folder and the cache
//! key from its secure storage, and reads its streams. The core:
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
//!   timeline as a window the app reads on demand. The diffs, the Inbox,
//!   the connection and notices arrive on [`Subscription`] streams
//!   ([`OrbitCore::thread_updates`] and its siblings), each starting with
//!   the current state;
//! * writes the thread list and the last-opened timelines to the encrypted
//!   cache, so the next launch starts on them with no connection.
//!
//! The streams are read on the app's own executor (an NSH task on the
//! engine thread, `next().await`). The blocking methods ([`OrbitCore::pair`],
//! [`OrbitCore::ping`], [`OrbitCore::unpair_host`]) belong off the main
//! thread; called from the core's own thread they fail with
//! [`MobileErrorKind::WrongThread`].

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::events::Subscription;
use crossfire::{AsyncRx, mpsc};
use orbit_net::state::{ClientState, ItemChange};
use orbit_net::{ConnectionStatus, RemoteClient, Update};
use orbit_proto::{Command, HostCommand, Reach, Reply, RequestId, ThreadId, ThreadPatch};
use serde::{Deserialize, Serialize};

use crate::cache::{self, Cache};
use crate::events::Hub;
use crate::hosts::{ConnectionProblem, HostSummary};
use crate::model::*;
use crate::requests::{Answer, InboxItem};

/// How often changed state is written to the cache.
const FLUSH_EVERY: Duration = Duration::from_secs(2);
/// How long `ping` waits.
const PING_TIMEOUT: Duration = Duration::from_secs(10);

/// Every unanswered request across the host's threads, oldest first
/// (the whole list each time: it is short).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxUpdate {
    pub items: Vec<InboxItem>,
}

/// Something the user asked for failed (an action, an answer): show it
/// briefly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub message: String,
}

/// The streams' buffers. A consumer that falls further behind than this
/// gets a resync (see [`crate::events`]).
const LIST_BUFFER: usize = 1024;
const TIMELINE_BUFFER: usize = 4096;
const SMALL_BUFFER: usize = 256;

/// What the app hears, one stream each.
pub(crate) struct Events {
    connection: Hub<ConnectionState>,
    threads: Hub<ThreadListDiff>,
    timelines: Hub<TimelineDiff>,
    inbox: Hub<InboxUpdate>,
    notices: Hub<Notice>,
    /// The code surfaces' changes (`crate::code`).
    pub(crate) code: Hub<crate::code::CodeUpdate>,
    /// The offline queue (`crate::outbox`).
    pub(crate) outbox: Hub<crate::outbox::OutboxUpdate>,
}

impl Events {
    fn new() -> Self {
        Events {
            connection: Hub::new(SMALL_BUFFER),
            threads: Hub::new(LIST_BUFFER),
            timelines: Hub::new(TIMELINE_BUFFER),
            inbox: Hub::new(SMALL_BUFFER),
            notices: Hub::new(SMALL_BUFFER),
            code: Hub::new(TIMELINE_BUFFER),
            outbox: Hub::new(SMALL_BUFFER),
        }
    }

    pub(crate) fn notice(&self, message: String) {
        self.notices.push(Notice { message });
    }

    fn close(&self) {
        self.connection.close();
        self.threads.close();
        self.timelines.close();
        self.inbox.close();
        self.notices.close();
        self.code.close();
        self.outbox.close();
    }
}

/// What a swipe or menu does to a thread. [`OrbitCore::act`] returns the
/// action that undoes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadAction {
    Pin,
    Unpin,
    /// Done for now: out of the active list.
    Settle,
    Unsettle,
    /// Hidden until `until_ms` (Unix ms); it wakes early when it needs you.
    Snooze { until_ms: u64 },
    Unsnooze,
    Archive,
    Unarchive,
    MarkRead,
    MarkUnread,
}

impl ThreadAction {
    fn patch(self) -> ThreadPatch {
        let mut patch = ThreadPatch::default();
        match self {
            ThreadAction::Pin => patch.pinned = Some(true),
            ThreadAction::Unpin => patch.pinned = Some(false),
            ThreadAction::Settle => patch.settled = Some(true),
            ThreadAction::Unsettle => patch.settled = Some(false),
            ThreadAction::Snooze { until_ms } => patch.snooze_until = Some(Some(until_ms)),
            ThreadAction::Unsnooze => patch.snooze_until = Some(None),
            ThreadAction::Archive => patch.archived = Some(true),
            ThreadAction::Unarchive => patch.archived = Some(false),
            ThreadAction::MarkRead => patch.unread = Some(false),
            ThreadAction::MarkUnread => patch.unread = Some(true),
        }
        patch
    }

    /// The action that puts `thread` back as it is now.
    fn undo(self, thread: &orbit_proto::Thread, now: u64) -> ThreadAction {
        match self {
            ThreadAction::Pin | ThreadAction::Unpin => if thread.pinned { ThreadAction::Pin } else { ThreadAction::Unpin },
            ThreadAction::Settle | ThreadAction::Unsettle => {
                if thread.settled_ms.is_some() { ThreadAction::Settle } else { ThreadAction::Unsettle }
            }
            ThreadAction::Snooze { .. } | ThreadAction::Unsnooze => match thread.snoozed_until {
                Some(until_ms) if until_ms > now => ThreadAction::Snooze { until_ms },
                _ => ThreadAction::Unsnooze,
            },
            ThreadAction::Archive | ThreadAction::Unarchive => {
                if thread.archived { ThreadAction::Archive } else { ThreadAction::Unarchive }
            }
            ThreadAction::MarkRead | ThreadAction::MarkUnread => {
                if thread.unread { ThreadAction::MarkUnread } else { ThreadAction::MarkRead }
            }
        }
    }

    /// [`Self::undo`] from the thread's row, when only that is known (the
    /// list came from the cache).
    fn undo_row(self, row: &ThreadRow, now: u64) -> ThreadAction {
        match self {
            ThreadAction::Pin | ThreadAction::Unpin => if row.pinned { ThreadAction::Pin } else { ThreadAction::Unpin },
            ThreadAction::Settle | ThreadAction::Unsettle => {
                if row.section == ThreadSection::Settled { ThreadAction::Settle } else { ThreadAction::Unsettle }
            }
            ThreadAction::Snooze { .. } | ThreadAction::Unsnooze => match row.snoozed_until {
                Some(until_ms) if until_ms > now => ThreadAction::Snooze { until_ms },
                _ => ThreadAction::Unsnooze,
            },
            // Rows are never archived ones.
            ThreadAction::Archive | ThreadAction::Unarchive => ThreadAction::Unarchive,
            ThreadAction::MarkRead | ThreadAction::MarkUnread => {
                if row.unread { ThreadAction::MarkUnread } else { ThreadAction::MarkRead }
            }
        }
    }

    /// `row` as it shows once the action is done (the order of
    /// [`ThreadRow::of`]); `None` when it leaves the list (archived).
    fn applied_to(self, mut row: ThreadRow, now: u64) -> Option<ThreadRow> {
        let mut settled = row.section == ThreadSection::Settled;
        match self {
            ThreadAction::Pin => row.pinned = true,
            ThreadAction::Unpin => row.pinned = false,
            ThreadAction::Settle => settled = true,
            ThreadAction::Unsettle => settled = false,
            ThreadAction::Snooze { until_ms } => row.snoozed_until = Some(until_ms),
            ThreadAction::Unsnooze => row.snoozed_until = None,
            ThreadAction::Archive => return None,
            ThreadAction::Unarchive => {}
            ThreadAction::MarkRead => row.unread = false,
            ThreadAction::MarkUnread => row.unread = true,
        }
        // Needs you and Working come from the agent, not from these.
        if !matches!(row.section, ThreadSection::NeedsYou | ThreadSection::Working) {
            row.section = if row.snoozed_until.is_some_and(|until| until > now) {
                ThreadSection::Snoozed
            } else if settled {
                ThreadSection::Settled
            } else if row.pinned {
                ThreadSection::Pinned
            } else {
                ThreadSection::Active
            };
        }
        Some(row)
    }

    fn failed(self) -> &'static str {
        match self {
            ThreadAction::Pin => "Couldn’t pin the thread",
            ThreadAction::Unpin => "Couldn’t unpin the thread",
            ThreadAction::Settle => "Couldn’t settle the thread",
            ThreadAction::Unsettle => "Couldn’t wake the thread",
            ThreadAction::Snooze { .. } => "Couldn’t snooze the thread",
            ThreadAction::Unsnooze => "Couldn’t wake the thread",
            ThreadAction::Archive => "Couldn’t archive the thread",
            ThreadAction::Unarchive => "Couldn’t restore the thread",
            ThreadAction::MarkRead | ThreadAction::MarkUnread => "Couldn’t mark the thread",
        }
    }
}

/// The address and code an `orbit://pair` link carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairLink {
    pub address: String,
    pub code: String,
}

/// Reads an `orbit://pair?host=…&code=…` link (a scanned QR code or an
/// opened app link).
pub fn parse_pair_link(text: String) -> Option<PairLink> {
    orbit_net::share::parse_pair_link(&text).map(|(address, code)| PairLink { address, code })
}

/// A fresh random key for the cache, for the app to keep in its secure
/// storage on first launch.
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

pub struct OrbitCore {
    /// Dropped with the core, from the app's thread: tasks stop with it.
    runtime: Option<tokio::runtime::Runtime>,
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) handle: tokio::runtime::Handle,
    cache: Mutex<Cache>,
    pub(crate) events: Events,
    shared: Mutex<Shared>,
}

#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) host: Option<HostRecord>,
    pub(crate) client: Option<RemoteClient>,
    /// Bumped whenever the connection is replaced: work for an older one
    /// stops.
    pub(crate) serial: u64,
    pub(crate) view: View,
    /// Stopped retrying: the host doesn't know this device any more. The
    /// reason it gave.
    halted: Option<String>,
    /// The selected host's offline queue (`crate::outbox`).
    pub(crate) outbox: crate::outbox::Outbox,
    /// The preview browser's forwards to the selected host
    /// (`crate::preview`).
    pub(crate) preview: Option<crate::preview::Preview>,
}

/// The cached thread list.
#[derive(Default, Serialize, Deserialize)]
struct CachedList {
    projects: Vec<ProjectRow>,
    threads: Vec<ThreadRow>,
    /// The Inbox when it was saved.
    #[serde(default)]
    inbox: Vec<InboxItem>,
    /// When it was saved (Unix ms).
    #[serde(default)]
    saved_ms: u64,
}

#[derive(Default)]
pub(crate) struct View {
    pub(crate) state: ClientState,
    rows: HashMap<u64, ThreadRow>,
    projects: Vec<ProjectRow>,
    /// The rows came from the cache and the host has not sent its own yet.
    from_cache: bool,
    /// Timelines the app shows.
    pub(crate) open: HashSet<ThreadId>,
    /// Cached rows of open timelines not loaded from the host yet.
    cached: HashMap<u64, Vec<TimelineRow>>,
    dirty_list: bool,
    dirty_timelines: HashSet<ThreadId>,
    last_flush: Option<Instant>,
    /// The Inbox as the app has it.
    inbox: Vec<InboxItem>,
    /// Per open timeline, each row's attempt and fold as last sent, so a
    /// retry that folds earlier rows sends them as updates.
    folds: HashMap<ThreadId, Vec<(u32, String)>>,
    /// What the code surfaces last sent (`crate::code`).
    pub(crate) code: crate::code::Sent,
}

/// What a batch produced for the streams, sent once the lock is released.
#[derive(Default)]
struct Out {
    connection: Option<ConnectionState>,
    threads: Option<ThreadListDiff>,
    timelines: Vec<TimelineDiff>,
    inbox: Option<Vec<InboxItem>>,
    code: Vec<crate::code::CodeUpdate>,
    /// Connected again with changes waiting: send them.
    drain: bool,
}

impl Out {
    /// Sends it on the streams. Call with the shared lock released: a
    /// lagged subscriber's resync reads the state again.
    fn emit(self, inner: &Inner) {
        let events = &inner.events;
        if let Some(state) = self.connection {
            events.connection.push(state);
        }
        if let Some(diff) = self.threads {
            events.threads.push_or(diff, || inner.list_resync());
        }
        if let Some(items) = self.inbox {
            events.inbox.push(InboxUpdate { items });
        }
        for diff in self.timelines {
            events.timelines.push_or(diff, || inner.timeline_resync());
        }
        for update in self.code {
            events.code.push(update);
        }
    }
}

impl View {
    /// The provider of a thread, which decides its requests' buttons.
    fn provider(&self, thread: ThreadId) -> orbit_proto::ProviderKind {
        self.state.threads.get(&thread).map(|t| t.config.provider).unwrap_or_default()
    }

    /// The Inbox from the threads, oldest request first.
    fn compute_inbox(&self) -> Vec<InboxItem> {
        let names: HashMap<u64, &str> = self.state.projects.iter().map(|p| (p.id.0, p.name.as_str())).collect();
        let mut items: Vec<InboxItem> = self
            .state
            .threads
            .values()
            .filter(|t| !t.side)
            .flat_map(|t| crate::requests::inbox_items(t, t.project.and_then(|p| names.get(&p.0).copied()).unwrap_or_default()))
            .collect();
        crate::requests::sort_inbox(&mut items);
        items
    }
}

fn now_ms() -> u64 {
    orbit_proto::now_ms()
}

/// The core's own runtime names its threads this.
const CORE_THREAD: &str = "orbit-mobile";

/// The blocking calls wait on the core's runtime, so they must not run on
/// one of its threads. Any other thread may call them, a blocking thread
/// of the app's own Tokio runtime (NSH's `blocking`) included.
fn not_on_core_thread() -> Result<(), MobileError> {
    match std::thread::current().name() {
        Some(CORE_THREAD) => Err(MobileError::wrong_thread()),
        _ => Ok(()),
    }
}

impl OrbitCore {
    /// Opens the core on `data_dir` (the app's private folder) with the
    /// 32-byte `cache_key` the app keeps apart from the file.
    pub fn new(data_dir: String, cache_key: Vec<u8>) -> Result<Self, MobileError> {
        let cache = Cache::open(&PathBuf::from(data_dir), &cache_key)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name(CORE_THREAD)
            .enable_all()
            .build()
            .map_err(|e| MobileError::storage(e.to_string()))?;
        let inner = Arc::new(Inner {
            handle: runtime.handle().clone(),
            cache: Mutex::new(cache),
            events: Events::new(),
            shared: Mutex::new(Shared::default()),
        });
        Ok(Self { runtime: Some(runtime), inner })
    }

    // ── Streams ──────────────────────────────────────────────────────────

    /// The connection to the selected host: now, then each change.
    pub fn connection_updates(&self) -> Arc<Subscription<ConnectionState>> {
        let now = connection_state(&self.inner.lock());
        self.inner.events.connection.subscribe(vec![now])
    }

    /// The thread list: the whole list as a reset (when a host is
    /// selected), then diffs.
    pub fn thread_updates(&self) -> Arc<Subscription<ThreadListDiff>> {
        self.inner.events.threads.subscribe(self.inner.list_resync())
    }

    /// The open timelines' diffs, a reset for each open one first.
    pub fn timeline_updates(&self) -> Arc<Subscription<TimelineDiff>> {
        self.inner.events.timelines.subscribe(self.inner.timeline_resync())
    }

    /// The Inbox: now, then whenever it changes.
    pub fn inbox_updates(&self) -> Arc<Subscription<InboxUpdate>> {
        let items = self.inner.lock().view.inbox.clone();
        self.inner.events.inbox.subscribe(vec![InboxUpdate { items }])
    }

    /// Failures of what the user asked for, to show briefly.
    pub fn notices(&self) -> Arc<Subscription<Notice>> {
        self.inner.events.notices.subscribe(Vec::new())
    }

    /// The code surfaces' changes: open threads' composers, terminal
    /// output, workflow runs, usage (see [`crate::code::CodeUpdate`]).
    pub fn code_updates(&self) -> Arc<Subscription<crate::code::CodeUpdate>> {
        let initial = crate::code::initial(&self.inner.lock().view);
        self.inner.events.code.subscribe(initial)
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
    /// (up to three minutes); `verify` is told the digits to show
    /// meanwhile. Saves the host and returns it; it is not connected yet.
    pub fn pair(
        &self,
        address_or_link: String,
        code: String,
        device_name: String,
        verify: impl Fn(String),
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
        let paired = orbit_net::share::pair(&address, &code, &device, verify).map_err(MobileError::host)?;
        let token = paired.token;
        // The address with the host's key pinned: what to connect to from now on.
        let address = paired.url;
        let id = orbit_net::share::random_hex(8).map_err(|e| MobileError::storage(e.to_string()))?;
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
        let id = orbit_net::share::random_hex(8).map_err(|e| MobileError::storage(e.to_string()))?;
        let name = if name.trim().is_empty() { host_label(&address) } else { name.trim().to_owned() };
        let info = HostInfo { id: id.clone(), name, address, paired_ms: now_ms(), last_connected_ms: 0 };
        self.inner.cache().put_host(&id, &HostRecord { info: info.clone(), token: token.trim().to_owned() })?;
        Ok(info)
    }

    pub fn rename_host(&self, host_id: String, name: String) -> Result<(), MobileError> {
        let mut record = self.inner.record(&host_id).ok_or_else(MobileError::unknown_host)?;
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

    /// Removes this device from the host too, then forgets the host here.
    /// Blocks while it asks the host (up to ten seconds or so). When the
    /// host can't be reached or is too old to do it, nothing is forgotten
    /// and the error says so: the app offers to forget it here only
    /// (`remove_host`) and to remove the device on the computer by hand.
    pub fn unpair_host(&self, host_id: String) -> Result<(), MobileError> {
        not_on_core_thread()?;
        let record = self.inner.record(&host_id).ok_or_else(MobileError::unknown_host)?;
        orbit_net::share::unpair(&record.info.address, &record.token).map_err(|why| {
            MobileError::host(format!("{why} Remove this device on {} in Settings › Hosts › Share, or forget it here only.", record.info.name))
        })?;
        self.remove_host(host_id)
    }

    /// Every paired host with how it is reached and what waits there: live
    /// counts for the connected host, the cached ones for the others.
    pub fn host_summaries(&self) -> Vec<HostSummary> {
        let (current, live) = {
            let shared = self.inner.lock();
            let current = shared.host.as_ref().map(|h| h.info.id.clone());
            // Rows the host sent (not the cache's): counts as of now.
            let live = (shared.host.is_some() && !shared.view.from_cache && shared.view.state.connection.is_some())
                .then(|| shared.view.rows.values().cloned().collect::<Vec<_>>());
            (current, live)
        };
        self.hosts()
            .into_iter()
            .map(|host| {
                let is_current = current.as_deref() == Some(host.id.as_str());
                match (&live, is_current) {
                    (Some(rows), true) => crate::hosts::summary_of(host, true, Some((rows, now_ms()))),
                    _ => {
                        let cached = self.inner.cache().get::<CachedList>(&host.id, "threads", "").ok().flatten();
                        match cached {
                            Some(list) => {
                                let at = if list.saved_ms > 0 { list.saved_ms } else { host.last_connected_ms };
                                crate::hosts::summary_of(host, is_current, Some((&list.threads, at)))
                            }
                            None => crate::hosts::summary_of(host, is_current, None),
                        }
                    }
                }
            })
            .collect()
    }

    // ── The connection ───────────────────────────────────────────────────

    /// Connects to `host_id`, replacing any other connection. The cached
    /// thread list is sent at once (`from_cache`), then the host's own.
    pub fn connect(&self, host_id: String) -> Result<(), MobileError> {
        let record = self.inner.record(&host_id).ok_or_else(MobileError::unknown_host)?;
        self.inner.flush(true);
        let out = {
            let mut shared = self.inner.lock();
            if let Some(client) = shared.client.take() {
                client.close();
            }
            shared.serial += 1;
            if shared.host.as_ref().is_none_or(|h| h.info.id != record.info.id) {
                shared.stop_preview();
            }
            shared.host = Some(record.clone());
            shared.view = View::default();
            shared.halted = None;
            shared.outbox = self.inner.cache().get(&host_id, crate::outbox::CACHE_KIND, "").ok().flatten().unwrap_or_default();
            let mut out = Out::default();
            if let Ok(Some(list)) = self.inner.cache().get::<CachedList>(&host_id, "threads", "") {
                shared.view.from_cache = true;
                shared.view.projects = list.projects.clone();
                shared.view.rows = list.threads.iter().map(|r| (r.id, r.clone())).collect();
                shared.view.inbox = list.inbox.clone();
                let mut threads = list.threads;
                sort_rows(&mut threads);
                out.threads = Some(ThreadListDiff { reset: true, upserted: threads, removed: vec![], projects: Some(list.projects), from_cache: true });
            }
            // The Inbox always starts afresh for a new host: cached, or empty.
            out.inbox = Some(shared.view.inbox.clone());
            self.inner.start_client(&mut shared, &record);
            out.connection = Some(connection_state(&shared));
            out
        };
        out.emit(&self.inner);
        self.inner.outbox_changed();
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
            shared.stop_preview();
            shared.host = None;
            shared.view = View::default();
            shared.halted = None;
            shared.outbox = Default::default();
            connection_state(&shared)
        };
        self.inner.events.connection.push(state);
        self.inner.outbox_changed();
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
        self.inner.events.connection.push(state);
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
            shared.halted = None;
            self.inner.start_client(&mut shared, &record);
            connection_state(&shared)
        };
        self.inner.events.connection.push(state);
    }

    /// While disconnected, try now instead of after the back-off (also
    /// after the host said it doesn't know this device: maybe it was
    /// paired again meanwhile).
    pub fn reconnect_now(&self) {
        let halted = self.inner.lock().halted.is_some();
        if halted {
            self.resume();
            return;
        }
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

    /// The Inbox as it is now (`inbox_changed` keeps it current).
    pub fn inbox(&self) -> Vec<InboxItem> {
        self.inner.lock().view.inbox.clone()
    }

    // ── Commands ─────────────────────────────────────────────────────────

    /// Pins, settles, snoozes, archives or marks a thread. Returns the
    /// action that undoes it (for an Undo snackbar), or `None` when the
    /// thread isn't known. The host's update arrives as a list diff; a
    /// failure arrives as a `notice`.
    pub fn act(&self, thread: u64, action: ThreadAction) -> Option<ThreadAction> {
        let id = ThreadId(thread);
        let (undo, client) = {
            let shared = self.inner.lock();
            // Started from the cache with no connection yet, only the row
            // is known: it says enough to undo.
            let undo = match shared.view.state.threads.get(&id) {
                Some(current) => action.undo(current, now_ms()),
                None => action.undo_row(shared.view.rows.get(&thread)?, now_ms()),
            };
            (undo, shared.client.clone())
        };
        if self.inner.send(client, Command::UpdateThread { id, patch: action.patch() }, action.failed()) {
            // Queued for later: the list shows it done now.
            self.inner.apply_offline(thread, action);
        }
        Some(undo)
    }

    // ── The offline queue ────────────────────────────────────────────────

    /// The selected host's changes waiting to be sent: now, then each
    /// change (see [`crate::outbox`]).
    pub fn outbox_updates(&self) -> Arc<Subscription<crate::outbox::OutboxUpdate>> {
        let now = self.inner.outbox_update();
        self.inner.events.outbox.subscribe(vec![now])
    }

    /// The changes waiting to be sent now.
    pub fn outbox(&self) -> crate::outbox::OutboxUpdate {
        self.inner.outbox_update()
    }

    /// Drops a waiting change: it is not sent.
    pub fn discard_queued(&self, id: u64) {
        let removed = {
            let mut shared = self.inner.lock();
            shared.outbox.remove(id)
        };
        if removed {
            self.inner.save_outbox();
            self.inner.outbox_changed();
        }
    }

    /// Answers a request (an approval, a question, a plan) inline or from
    /// the Inbox. The request leaves the Inbox when the host has it; a
    /// failure arrives as a `notice`.
    pub fn answer(&self, thread: u64, request: u64, answer: Answer) {
        let client = self.inner.lock().client.clone();
        let command = Command::Resolve { thread: ThreadId(thread), request: RequestId(request), decision: answer.into() };
        self.inner.send(client, command, "Couldn’t send the answer");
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
            out.code.extend(crate::code::refresh(&mut shared.view, id));
            // Opening it is reading it (sent once the lock is released).
            let unread = shared.view.state.threads.get(&id).is_some_and(|t| t.unread);
            (out, unread.then(|| shared.client.clone()))
        };
        let (out, mark_read) = out;
        if let Some(client) = mark_read {
            self.inner.send(client, Command::UpdateThread { id: ThreadId(thread), patch: ThreadAction::MarkRead.patch() }, "");
        }
        out.emit(&self.inner);
    }

    /// The ids of an open timeline's rows, in order: stable keys for the
    /// app's list, cheap to read whole while the rows themselves are read
    /// by window.
    pub fn timeline_ids(&self, thread: u64) -> Vec<u64> {
        let shared = self.inner.lock();
        if let Some(timeline) = shared.view.state.timeline(ThreadId(thread)) {
            return timeline.items().iter().map(|i| i.id.0).collect();
        }
        shared.view.cached.get(&thread).map(|rows| rows.iter().map(|r| r.id).collect()).unwrap_or_default()
    }

    /// Stops showing a thread's timeline.
    pub fn close_timeline(&self, thread: u64) {
        let mut shared = self.inner.lock();
        let id = ThreadId(thread);
        if !shared.view.open.remove(&id) {
            return;
        }
        shared.view.cached.remove(&thread);
        shared.view.folds.remove(&id);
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
        let id = ThreadId(thread);
        if let Some(timeline) = shared.view.state.timeline(id) {
            let items = timeline.items();
            let folds = attempts(items);
            return rows_of(items, range(items.len()), &folds, thread, shared.view.provider(id));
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
                            Some(reset_diff(&mut shared.view, id))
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
                inner.events.timelines.push_or(diff, || inner.timeline_resync());
            }
        });
    }
}

impl Drop for OrbitCore {
    fn drop(&mut self) {
        self.inner.events.close();
        self.inner.flush(true);
        {
            let mut shared = self.inner.lock();
            shared.stop_preview();
            if let Some(client) = shared.client.take() {
                client.close();
            }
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
    let (phase, reason) = if let Some(reason) = &shared.halted {
        (ConnectionPhase::Disconnected, reason.clone())
    } else if shared.client.is_none() {
        (ConnectionPhase::Offline, String::new())
    } else {
        match &shared.view.state.connection {
            None | Some(ConnectionStatus::Connecting) => (ConnectionPhase::Connecting, String::new()),
            Some(ConnectionStatus::Connected) => (ConnectionPhase::Connected, String::new()),
            Some(ConnectionStatus::Disconnected { reason }) => (ConnectionPhase::Disconnected, reason.clone()),
        }
    };
    let problem = crate::hosts::problem_of(&reason);
    let fix = match &shared.host {
        Some(host) => crate::hosts::fix_for(problem, &host.info.name, &host.info.address),
        None => String::new(),
    };
    ConnectionState { host_id, phase, reason, problem, fix }
}

/// "Read the timeline again": the app drops what it shows and reads its
/// visible window.
fn reset_diff(view: &mut View, thread: ThreadId) -> TimelineDiff {
    let (total, has_earlier, folds) = match view.state.timeline(thread) {
        Some(t) => (t.items().len() as u32, t.earlier().is_some(), attempts(t.items())),
        None => (0, false, Vec::new()),
    };
    view.folds.insert(thread, folds);
    TimelineDiff { thread: thread.0, reset: true, total, has_earlier, changes: vec![], from_cache: false }
}

/// A batch's item changes as row changes, or `None` when they can't be
/// replayed in order from the final state (a removal, or an insert before
/// the end): then the app resets the timeline. Rows a retry folded (or
/// unfolded) are sent as updates too.
fn incremental(view: &mut View, thread: ThreadId, changes: &[ItemChange]) -> Option<TimelineDiff> {
    let provider = view.provider(thread);
    let timeline = view.state.timeline(thread)?;
    let items = timeline.items();
    let folds = attempts(items);
    let inserts = changes.iter().filter(|c| matches!(c, ItemChange::Inserted(_))).count();
    let before = items.len().checked_sub(inserts)?;
    let mut len = before;
    let mut out = Vec::with_capacity(changes.len());
    let mut touched = HashSet::new();
    for change in changes {
        match *change {
            ItemChange::Inserted(ix) if ix == len => {
                len += 1;
                touched.insert(ix);
                out.push(RowChange { kind: ChangeKind::Inserted, index: ix as u32, row: Some(row_at(items, ix, &folds, thread.0, provider)) });
            }
            ItemChange::Updated(ix) if ix < len => {
                // Collapse a run of updates to one row (streaming deltas).
                if let Some(last) = out.last()
                    && last.kind == ChangeKind::Updated
                    && last.index == ix as u32
                {
                    continue;
                }
                touched.insert(ix);
                out.push(RowChange { kind: ChangeKind::Updated, index: ix as u32, row: Some(row_at(items, ix, &folds, thread.0, provider)) });
            }
            _ => return None,
        }
    }
    if let Some(sent) = view.folds.get(&thread) {
        for ix in 0..before.min(sent.len()) {
            if sent[ix] != folds[ix] && !touched.contains(&ix) {
                out.push(RowChange { kind: ChangeKind::Updated, index: ix as u32, row: Some(row_at(items, ix, &folds, thread.0, provider)) });
            }
        }
    }
    let diff = TimelineDiff {
        thread: thread.0,
        reset: false,
        total: items.len() as u32,
        has_earlier: timeline.earlier().is_some(),
        changes: out,
        from_cache: false,
    };
    view.folds.insert(thread, folds);
    Some(diff)
}

impl Inner {
    pub(crate) fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The whole thread list as a reset, for a new or lagged subscriber;
    /// nothing while no host is selected.
    fn list_resync(&self) -> Vec<ThreadListDiff> {
        let shared = self.lock();
        if shared.host.is_none() {
            return Vec::new();
        }
        let mut threads: Vec<ThreadRow> = shared.view.rows.values().cloned().collect();
        sort_rows(&mut threads);
        vec![ThreadListDiff {
            reset: true,
            upserted: threads,
            removed: vec![],
            projects: Some(shared.view.projects.clone()),
            from_cache: shared.view.from_cache,
        }]
    }

    /// A reset of every open timeline, for a new or lagged subscriber.
    fn timeline_resync(&self) -> Vec<TimelineDiff> {
        let mut shared = self.lock();
        let mut open: Vec<ThreadId> = shared.view.open.iter().copied().collect();
        open.sort_unstable_by_key(|t| t.0);
        open.into_iter()
            .filter_map(|thread| {
                if shared.view.state.timeline(thread).is_some() {
                    return Some(reset_diff(&mut shared.view, thread));
                }
                let rows = shared.view.cached.get(&thread.0)?;
                Some(TimelineDiff {
                    thread: thread.0,
                    reset: true,
                    total: rows.len() as u32,
                    has_earlier: true,
                    changes: vec![],
                    from_cache: true,
                })
            })
            .collect()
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
        shared.follow_preview(&record.info.id, &client);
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
                    let drain = out.drain;
                    out.emit(&self);
                    if drain {
                        self.drain_outbox(serial);
                    }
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
            out.drain = matches!(shared.view.state.connection, Some(ConnectionStatus::Connected)) && !shared.outbox.items.is_empty();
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
        if changes.reset || !changes.threads.is_empty() || !changes.removed_threads.is_empty() || changes.projects {
            let inbox = shared.view.compute_inbox();
            if inbox != shared.view.inbox {
                shared.view.inbox = inbox.clone();
                shared.view.dirty_list = true;
                out.inbox = Some(inbox);
            }
        }
        // The host doesn't know this device any more: stop retrying (the
        // app offers to pair again or forget the host).
        if changes.connection
            && let Some(ConnectionStatus::Disconnected { reason }) = &shared.view.state.connection
            && crate::hosts::problem_of(reason) == ConnectionProblem::Removed
        {
            shared.halted = Some(reason.clone());
            shared.serial += 1;
            shared.stop_preview();
            if let Some(client) = shared.client.take() {
                client.close();
            }
            out.connection = Some(connection_state(shared));
        }
        crate::code::collect(&mut shared.view, &changes, &mut out.code);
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
            let diff = match incremental(view, *thread, items) {
                Some(diff) => diff,
                None => reset_diff(view, *thread),
            };
            out.timelines.push(diff);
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
            let mut composer = None;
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
                            composer = crate::code::refresh(&mut shared.view, thread);
                            Some(reset_diff(&mut shared.view, thread))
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
                inner.events.timelines.push_or(diff, || inner.timeline_resync());
            }
            if let Some(update) = composer {
                inner.events.code.push(update);
            }
        });
    }

    /// Sends `command` without waiting; when it fails, the notices hear
    /// `failed` (nothing when it is empty) with the reason.
    ///
    /// A command that keeps its meaning later waits in the offline queue
    /// instead while the host isn't connected: then it returns `true`.
    /// Call with the shared lock released.
    fn send(self: &Arc<Self>, client: Option<RemoteClient>, command: Command, failed: &str) -> bool {
        if crate::outbox::queueable(&command) && self.queue_if_offline(&command, failed) {
            return true;
        }
        let failed = failed.to_owned();
        let Some(client) = client else {
            if !failed.is_empty() {
                self.events.notice(format!("{failed}: not connected to the host."));
            }
            return false;
        };
        let retry = crate::outbox::queueable(&command).then(|| command.clone());
        let reply = client.call(command);
        let inner = self.clone();
        self.handle.spawn(async move {
            let error = match reply.await {
                Ok(Ok(_)) => return,
                // It never left the phone (the connection dropped just
                // before): it waits for the next one.
                Ok(Err(message)) if message == crate::outbox::NOT_CONNECTED && retry.is_some() => {
                    if let Some(command) = retry {
                        inner.queue(&command, &failed);
                    }
                    return;
                }
                Ok(Err(message)) => message,
                Err(_) => "the connection closed before the host answered.".to_owned(),
            };
            if !failed.is_empty() {
                inner.events.notice(format!("{failed}: {error}"));
            }
        });
        false
    }

    // ── The offline queue (`crate::outbox`) ──────────────────────────────

    /// Queues `command` when a host is selected but not connected.
    fn queue_if_offline(self: &Arc<Self>, command: &Command, failed: &str) -> bool {
        {
            let shared = self.lock();
            if shared.host.is_none() || connection_state(&shared).phase == ConnectionPhase::Connected {
                return false;
            }
        }
        self.queue(command, failed);
        true
    }

    /// Adds `command` to the selected host's queue.
    fn queue(self: &Arc<Self>, command: &Command, failed: &str) {
        {
            let mut shared = self.lock();
            if shared.host.is_none() {
                return;
            }
            shared.outbox.push(command, failed, now_ms());
        }
        self.save_outbox();
        self.outbox_changed();
    }

    pub(crate) fn outbox_update(&self) -> crate::outbox::OutboxUpdate {
        let shared = self.lock();
        crate::outbox::OutboxUpdate {
            host_id: shared.host.as_ref().map(|h| h.info.id.clone()),
            items: shared.outbox.changes(),
            sending: shared.outbox.sending,
            threads: shared.outbox.threads(),
        }
    }

    pub(crate) fn outbox_changed(&self) {
        self.events.outbox.push(self.outbox_update());
    }

    /// Writes the selected host's queue to the cache.
    pub(crate) fn save_outbox(&self) {
        let (host, outbox) = {
            let shared = self.lock();
            let Some(host) = shared.host.as_ref().map(|h| h.info.id.clone()) else { return };
            (host, shared.outbox.clone())
        };
        if let Err(err) = self.cache().put(&host, crate::outbox::CACHE_KIND, "", &outbox) {
            log::warn!("saving the offline queue: {err}");
        }
    }

    /// Shows a queued thread action in the list at once.
    fn apply_offline(&self, thread: u64, action: ThreadAction) {
        let diff = {
            let mut shared = self.lock();
            let view = &mut shared.view;
            let Some(row) = view.rows.get(&thread).cloned() else { return };
            let from_cache = view.from_cache;
            view.dirty_list = true;
            match action.applied_to(row, now_ms()) {
                Some(row) => {
                    view.rows.insert(thread, row.clone());
                    ThreadListDiff { reset: false, upserted: vec![row], removed: vec![], projects: None, from_cache }
                }
                None => {
                    view.rows.remove(&thread);
                    ThreadListDiff { reset: false, upserted: vec![], removed: vec![thread], projects: None, from_cache }
                }
            }
        };
        self.events.threads.push_or(diff, || self.list_resync());
    }

    /// The connection is back: sends the queue in order, one at a time,
    /// each leaving it when the host has it. Stops when the connection goes
    /// again; the rest wait for the next one.
    fn drain_outbox(self: &Arc<Self>, serial: u64) {
        {
            let mut shared = self.lock();
            if shared.outbox.items.is_empty() || shared.outbox.sending {
                return;
            }
            shared.outbox.sending = true;
        }
        self.outbox_changed();
        let inner = self.clone();
        self.handle.spawn(async move {
            loop {
                let next = {
                    let shared = inner.lock();
                    if shared.serial != serial {
                        None
                    } else {
                        shared.outbox.items.first().cloned().zip(shared.client.clone())
                    }
                };
                let Some((queued, client)) = next else { break };
                let Some(command) = queued.command() else {
                    // Written by another version and no longer readable.
                    inner.lock().outbox.remove(queued.change.id);
                    continue;
                };
                let error = match client.call(command).await {
                    Ok(Ok(_)) => None,
                    Ok(Err(message)) if message == crate::outbox::NOT_CONNECTED => break,
                    Ok(Err(message)) => Some(message),
                    Err(_) => break,
                };
                inner.lock().outbox.remove(queued.change.id);
                inner.save_outbox();
                if let Some(error) = error {
                    inner.events.notice(format!("{}: {error}", queued.failed));
                }
                inner.outbox_changed();
            }
            inner.lock().outbox.sending = false;
            inner.save_outbox();
            inner.outbox_changed();
        });
    }

    /// Sends `command` on the current connection without waiting; a
    /// failure reaches the notices as `failed: why`.
    pub(crate) fn send_command(self: &Arc<Self>, command: Command, failed: &str) {
        let client = self.lock().client.clone();
        self.send(client, command, failed);
    }

    /// Sends `command` and waits for the host's reply, on any executor.
    pub(crate) async fn ask(&self, command: Command) -> Result<Reply, MobileError> {
        let reply = {
            let shared = self.lock();
            let client = shared.client.as_ref().ok_or_else(|| MobileError::host("Not connected to the computer."))?;
            client.call(command)
        };
        match reply.await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(message)) => Err(MobileError::host(message)),
            Err(_) => Err(MobileError::host("The connection closed before the computer answered.")),
        }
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
                CachedList { projects: view.projects.clone(), threads, inbox: view.inbox.clone(), saved_ms: now_ms() }
            });
            let timelines: Vec<(ThreadId, Vec<TimelineRow>)> = std::mem::take(&mut view.dirty_timelines)
                .into_iter()
                .filter_map(|thread| {
                    let provider = view.provider(thread);
                    let items = view.state.timeline(thread)?.items();
                    let from = items.len().saturating_sub(cache::KEEP_ROWS);
                    let folds = attempts(items);
                    Some((thread, rows_of(items, from..items.len(), &folds, thread.0, provider)))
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
