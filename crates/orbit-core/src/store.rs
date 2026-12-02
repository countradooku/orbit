//! Durable state that stays small.
//!
//! Layout of the data directory:
//!
//! ```text
//! meta.log            projects, threads, defaults, settings, drafts (durable envelopes)
//! threads/<id>.log    one thread's timeline records
//! blobs/<ab>/<hash>   attachments and large tool outputs, by BLAKE3 hash
//! ```
//!
//! Three rules keep it from growing the way T3 Code's event store did:
//!
//! 1. Timelines are loaded only when a thread is opened and dropped when it is
//!    closed, so memory follows what is on screen, not the whole history.
//! 2. Streaming deltas are never written; an item is written when it
//!    completes (and at most every few seconds while it streams).
//! 3. Every log is compacted once its dead records outweigh its live ones,
//!    and deleting a thread deletes its log, blobs and checkpoints.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use bitcode::{Decode, Encode};
use orbit_proto::legacy;
use orbit_proto::*;

/// A record in a thread's log.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TimelineRecord {
    Upsert(Item),
    Remove(ItemId),
}

/// A timeline record as schema versions up to 3 wrote it (items as
/// [`legacy::v3::Item`]). Those timeline logs have no version header.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
enum TimelineRecordV3 {
    Upsert(legacy::v3::Item),
    Remove(ItemId),
}

impl From<TimelineRecordV3> for TimelineRecord {
    fn from(record: TimelineRecordV3) -> Self {
        match record {
            TimelineRecordV3::Upsert(item) => TimelineRecord::Upsert(item.into()),
            TimelineRecordV3::Remove(id) => TimelineRecord::Remove(id),
        }
    }
}

/// A timeline record as schemas 4 (bitcode) and 5 (wincode) wrote it
/// (items as [`legacy::v5::Item`]).
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
enum TimelineRecordV5 {
    Upsert(legacy::v5::Item),
    Remove(ItemId),
}

impl From<TimelineRecordV5> for TimelineRecord {
    fn from(record: TimelineRecordV5) -> Self {
        match record {
            TimelineRecordV5::Upsert(item) => TimelineRecord::Upsert(item.into()),
            TimelineRecordV5::Remove(id) => TimelineRecord::Remove(id),
        }
    }
}

/// Decodes one timeline record written at schema `version`.
fn decode_timeline(version: u32, payload: &[u8]) -> Result<TimelineRecord, FrameError> {
    match version {
        ..=3 => bitcode_decode::<TimelineRecordV3>(payload).map(Into::into),
        legacy::LAST_BITCODE_VERSION => bitcode_decode::<TimelineRecordV5>(payload).map(Into::into),
        5 => decode::<TimelineRecordV5>(payload).map(Into::into),
        _ => decode::<TimelineRecord>(payload),
    }
}

/// Append-only file of CRC-framed records with crash recovery.
struct Log {
    path: PathBuf,
    /// `None` only transiently while the file is being replaced.
    file: Option<File>,
    /// Records written since the last compaction (including replayed ones).
    records: usize,
    buf: Vec<u8>,
    codec: Codec,
    /// The version frame every rewrite starts with, for versioned logs.
    header: Option<Vec<u8>>,
}

fn header_version(header: &[u8]) -> u32 {
    u32::from_le_bytes(header[header.len() - 4..].try_into().unwrap())
}

/// Marks a meta log; followed by its schema version. Logs from before
/// versioning have no such frame and are version 1 (see
/// [`orbit_proto::legacy`]).
const META_MAGIC: &[u8] = b"orbit/meta\0";

fn meta_header() -> Vec<u8> {
    let mut header = META_MAGIC.to_vec();
    header.extend_from_slice(&legacy::META_VERSION.to_le_bytes());
    header
}

/// Marks a thread's timeline log; followed by the schema version, which
/// it shares with the meta log. Timeline logs from before version 4 have
/// no such frame.
const TIMELINE_MAGIC: &[u8] = b"orbit/thread\0";

fn timeline_header() -> Vec<u8> {
    let mut header = TIMELINE_MAGIC.to_vec();
    header.extend_from_slice(&legacy::META_VERSION.to_le_bytes());
    header
}

/// A timeline log's schema version and its records, from its bytes.
fn read_timeline(bytes: &[u8]) -> (u32, FrameReader<'_>) {
    let mut peek = FrameReader::new(bytes);
    if let Ok(first) = peek.next_payload()
        && first.len() == TIMELINE_MAGIC.len() + 4
        && first.starts_with(TIMELINE_MAGIC)
    {
        return (header_version(first), peek);
    }
    (1, FrameReader::new(bytes))
}

/// A log's header names a schema version newer than this Orbit reads.
#[derive(Debug)]
struct NewerVersion {
    path: PathBuf,
}

impl NewerVersion {
    fn is(err: &io::Error) -> bool {
        err.get_ref().is_some_and(|inner| inner.is::<NewerVersion>())
    }
}

impl std::fmt::Display for NewerVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} was written by a newer version of Orbit; update Orbit to open it.", self.path.display())
    }
}

impl std::error::Error for NewerVersion {}

impl Log {
    /// Opens `path`, returning the log, every valid record in it and the
    /// schema version it was written with. A torn or corrupted tail (crash
    /// mid-write) is truncated away.
    ///
    /// With a `header` (magic bytes followed by a little-endian `u32`
    /// version), the log's first frame names its schema version; a log
    /// without one is version 1, from before logs were versioned. A new
    /// file starts with `header`. `decode` reads one record of a version.
    ///
    /// A log whose header names a version above `newest` was written by a
    /// newer Orbit. It is refused with [`NewerVersion`] as soon as the header
    /// is read, before any record is decoded, so that this (older) Orbit
    /// never mistakes records it cannot read for a torn tail and truncates
    /// them away.
    fn open<T>(
        path: &Path,
        header: Option<Vec<u8>>,
        newest: u32,
        mut decode: impl FnMut(u32, &[u8]) -> Result<T, FrameError>,
    ) -> io::Result<(Self, Vec<T>, u32)> {
        if let Some(dir) = path.parent() {
            crate::private_fs::create_dir_all(dir)?;
        }
        let mut bytes = Vec::new();
        if let Ok(mut f) = File::open(path) {
            f.read_to_end(&mut bytes)?;
        }
        let mut reader = FrameReader::new(&bytes);
        let mut version = 1;
        if let Some(header) = &header {
            let magic = &header[..header.len() - 4];
            let mut peek = FrameReader::new(&bytes);
            if let Ok(first) = peek.next_payload()
                && first.len() == header.len()
                && first.starts_with(magic)
            {
                version = header_version(first);
                reader = peek;
            }
        }
        if version > newest {
            return Err(io::Error::new(io::ErrorKind::InvalidData, NewerVersion { path: path.to_owned() }));
        }
        let mut out = Vec::new();
        loop {
            let start = reader.position();
            match reader.next_payload().and_then(|payload| decode(version, payload)) {
                Ok(record) => out.push(record),
                Err(FrameError::Incomplete) if reader.position() == bytes.len() => break,
                Err(err) => {
                    // Keep everything before the bad record.
                    let valid = if matches!(err, FrameError::Decode(_)) { start } else { reader.position() };
                    log::warn!("{}: dropping {} bytes after a bad record ({err})", path.display(), bytes.len() - valid);
                    reader = FrameReader::new(&bytes[..valid]);
                    while reader.next_payload().is_ok() {}
                    break;
                }
            }
        }
        let valid = reader.position() as u64;
        if valid < bytes.len() as u64 {
            // An append-only handle cannot truncate on Windows; use a writer.
            OpenOptions::new().write(true).open(path)?.set_len(valid)?;
        }
        let mut file = crate::private_fs::options().create(true).append(true).open(path)?;
        if valid == 0
            && let Some(header) = &header
        {
            let mut frame = Vec::new();
            write_raw_frame(header, &mut frame);
            file.write_all(&frame)?;
            version = header_version(header);
        }
        let records = out.len();
        Ok((
            Self {
                path: path.to_owned(),
                file: Some(file),
                records,
                buf: Vec::with_capacity(4096),
                codec: Codec::new(),
                header,
            },
            out,
            version,
        ))
    }

    fn append<T: Wire>(&mut self, record: &T) -> io::Result<()> {
        self.buf.clear();
        self.codec.write_frame(record, &mut self.buf);
        self.file.as_mut().expect("log file is open").write_all(&self.buf)?;
        self.records += 1;
        Ok(())
    }

    /// Atomically replaces the log's contents with `records`.
    fn rewrite<'a, T: Wire + 'a>(&mut self, records: impl IntoIterator<Item = &'a T>) -> io::Result<()> {
        let tmp = self.path.with_extension("log.tmp");
        let mut out = Vec::new();
        if let Some(header) = &self.header {
            write_raw_frame(header, &mut out);
        }
        let mut count = 0;
        for record in records {
            self.codec.write_frame(record, &mut out);
            count += 1;
        }
        {
            let mut f = crate::private_fs::options().write(true).create(true).truncate(true).open(&tmp)?;
            f.write_all(&out)?;
            f.sync_all()?;
        }
        // Windows refuses to replace a file that is still open.
        self.file = None;
        let renamed = fs::rename(&tmp, &self.path);
        self.file = Some(crate::private_fs::options().create(true).append(true).open(&self.path)?);
        renamed?;
        self.records = count;
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        match &self.file {
            Some(file) => file.sync_data(),
            None => Ok(()),
        }
    }
}

/// A loaded timeline: items in display order with an id index.
#[derive(Default)]
pub struct Timeline {
    items: Vec<Item>,
    index: HashMap<ItemId, usize>,
}

impl Timeline {
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn get(&self, id: ItemId) -> Option<&Item> {
        self.index.get(&id).map(|&ix| &self.items[ix])
    }

    pub fn get_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        self.index.get(&id).map(|&ix| &mut self.items[ix])
    }

    fn upsert(&mut self, item: Item) {
        match self.index.get(&item.id) {
            Some(&ix) => self.items[ix] = item,
            None => {
                self.index.insert(item.id, self.items.len());
                self.items.push(item);
            }
        }
    }

    fn remove(&mut self, id: ItemId) {
        if let Some(ix) = self.index.remove(&id) {
            self.items.remove(ix);
            for item in &self.items[ix..] {
                *self.index.get_mut(&item.id).unwrap() -= 1;
            }
        }
    }

    fn apply(&mut self, record: TimelineRecord) {
        match record {
            TimelineRecord::Upsert(item) => self.upsert(item),
            TimelineRecord::Remove(id) => self.remove(id),
        }
    }
}

/// How much one page of a timeline holds ([`Timeline::page`]): whole
/// turns, up to the first limit reached, but always at least one turn
/// however large, so a turn is never cut in two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagePolicy {
    /// Turns that open with your message.
    pub user_turns: u32,
    pub items: usize,
    /// Approximate size on the wire ([`approx_size`]).
    pub bytes: usize,
}

impl PagePolicy {
    /// About ten of your turns, which is a few screens: what a reader looks
    /// at when they open a thread.
    pub const DEFAULT: Self = Self { user_turns: 10, items: 500, bytes: 1 << 20 };
}

/// Whole turns of a timeline ([`Timeline::page`]).
#[derive(Debug, PartialEq)]
pub struct Page {
    /// In display order.
    pub items: Vec<Item>,
    /// The oldest turn in `items` (the turn it stopped before, when empty).
    pub first_turn: u32,
    /// Turns older than `first_turn` exist.
    pub earlier: bool,
}

/// About how many bytes `item` takes on the wire: its text, and a little
/// for the rest.
pub fn approx_size(item: &Item) -> usize {
    const FILE: usize = 48;
    32 + match &item.body {
        ItemBody::User(m) => m.text.len() + m.attachments.len() * 160,
        ItemBody::Assistant { text } | ItemBody::Reasoning { text } | ItemBody::Notice { text, .. } => text.len(),
        ItemBody::Tool(c) => {
            c.call_id.len() + c.name.len() + c.title.len() + c.input.len() + c.output.len() + c.files.len() * FILE
        }
        ItemBody::Plan { steps } => steps.iter().map(|s| s.text.len() + 2).sum(),
        ItemBody::Request(r) => 64 * (1 + r.choices.len()) + match &r.kind {
            RequestKind::Command { command, cwd, reason } => command.len() + cwd.len() + reason.len(),
            RequestKind::FileChange { path, diff } => path.len() + diff.len(),
            RequestKind::Tool { name, input } => name.len() + input.len(),
            RequestKind::Question { header, question, options, .. } => {
                header.len() + question.len() + options.iter().map(|o| o.label.len() + o.description.len() + 64).sum::<usize>()
            }
            RequestKind::Plan { plan } => plan.len(),
            RequestKind::Secret { name, prompt } => name.len() + prompt.len(),
            RequestKind::Link { machine, reason } => machine.len() + reason.len(),
        },
        ItemBody::Delivery(d) => d.title.len() + d.text.len() + d.attachments.len() * 160,
        ItemBody::TurnEnd(s) => 128 + s.files.len() * FILE,
        ItemBody::Handoff(h) => h.from.len() + h.to.len() + h.context.len(),
        ItemBody::Lifecycle(l) => 64 + match l {
            Lifecycle::ForkedFrom { title, .. } | Lifecycle::ForkedInto { title, .. } => title.len(),
            _ => 0,
        },
    }
}

impl Timeline {
    /// The newest whole turns before turn `before` (from the end when
    /// `None`), read backwards by item, as many as `policy` allows; with
    /// [`Reach::Item`] at least back to that item's turn, with
    /// [`Reach::All`] back to the first.
    ///
    /// Turns, not items, are the unit: a message that waited in the queue
    /// is older (by id) than the end of the turn before it, so a page cut
    /// by id would split a turn.
    pub fn page(&self, before: Option<u32>, reach: Reach, policy: PagePolicy) -> Page {
        let before = before.unwrap_or(u32::MAX);
        // Per turn, newest last: items, approximate bytes, opened by you.
        let mut turns: std::collections::BTreeMap<u32, (usize, usize, bool)> = Default::default();
        for item in self.items.iter().rev().filter(|i| i.turn < before) {
            let turn = turns.entry(item.turn).or_default();
            turn.0 += 1;
            turn.1 += approx_size(item);
            turn.2 |= matches!(&item.body, ItemBody::User(m) if !m.steer);
        }
        let Some(&oldest) = turns.keys().next() else {
            return Page { items: Vec::new(), first_turn: if before == u32::MAX { 0 } else { before }, earlier: false };
        };
        let mut first = *turns.keys().next_back().unwrap();
        let (mut items, mut bytes, mut users) = (0usize, 0usize, 0u32);
        for (&turn, &(n, size, user)) in turns.iter().rev() {
            let over = items + n > policy.items || bytes + size > policy.bytes || users + user as u32 > policy.user_turns;
            if over && items > 0 {
                break;
            }
            (items, bytes, users) = (items + n, bytes + size, users + user as u32);
            first = turn;
        }
        match reach {
            Reach::Page => {}
            Reach::All => first = oldest,
            Reach::Item(id) => {
                if let Some(item) = self.get(id).filter(|i| i.turn < before) {
                    first = first.min(item.turn);
                }
            }
        }
        Page {
            items: self.items.iter().filter(|i| i.turn >= first && i.turn < before).cloned().collect(),
            first_turn: first,
            earlier: oldest < first,
        }
    }
}

struct OpenTimeline {
    log: Log,
    timeline: Timeline,
}

/// The data folder's lock, held for the store's lifetime: one engine per
/// data folder.
///
/// It is released explicitly when dropped, not just by closing the file:
/// the lock belongs to the open file, and closing one handle on it does not
/// release it while another lives. On Linux and macOS a child process forked
/// by any other thread (an agent, git, a terminal) holds a copy of every
/// descriptor until it calls `exec`, so closing ours could leave the folder
/// locked for that long, and an engine reopened on the folder at that moment
/// (a restart, the app handing the folder to the background host) was
/// refused as "another Orbit". An unlock releases it at once.
struct FolderLock(File);

impl Drop for FolderLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// The key a blob is stored under: the hex BLAKE3 of its bytes. A client
/// can know an attachment's hash before the host answers.
pub fn blob_hash(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

/// All durable state of one engine.
pub struct Store {
    _lock: FolderLock,
    dir: PathBuf,
    meta: Log,
    /// Identifies this process lifetime. Sequence numbers are only comparable
    /// within one epoch; a client that sees a new epoch resyncs from a
    /// snapshot instead of replaying `since`.
    epoch: u64,
    seq: u64,
    projects: Vec<Project>,
    threads: HashMap<ThreadId, Thread>,
    defaults: ThreadConfig,
    /// Unsent composer messages; never empty drafts.
    drafts: HashMap<DraftTarget, Draft>,
    settings: Settings,
    open: HashMap<ThreadId, OpenTimeline>,
    /// Automations and their recent runs.
    automations: crate::automations::records::Records,
    /// Workflow runs.
    workflow_runs: crate::workflows::records::Runs,
    /// Projects' configurations (`engine/workspaces.rs`).
    project_configs: HashMap<ProjectId, ProjectConfig>,
    /// Threads whose turn was running when the last process ended: the
    /// restart cut it off (see [`Store::take_cut_off`]).
    cut_off: Vec<ThreadId>,
}

impl Store {
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        // Owner-only from the outset: it holds every conversation.
        crate::private_fs::create_dir_all(&dir)?;
        crate::private_fs::create_dir_all(&dir.join("threads"))?;
        let lock = crate::private_fs::options().create(true).truncate(false).write(true).open(dir.join("lock"))?;
        if let Err(err) = lock.try_lock() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("another Orbit is already using {} ({err})", dir.display()),
            ));
        }
        crate::private_fs::create_dir_all(&dir.join("blobs"))?;
        let (meta, records, version) =
            Log::open(&dir.join("meta.log"), Some(meta_header()), legacy::META_VERSION, legacy::decode_envelope).map_err(
                |err| match NewerVersion::is(&err) {
                    true => io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{} was written by a newer version of Orbit; update Orbit to open it.", dir.display()),
                    ),
                    false => err,
                },
            )?;
        let mut store = Self {
            _lock: FolderLock(lock),
            dir,
            meta,
            epoch: next_raw_id(),
            seq: 0,
            projects: Vec::new(),
            threads: HashMap::new(),
            defaults: ThreadConfig::default(),
            drafts: HashMap::new(),
            settings: Settings::default(),
            open: HashMap::new(),
            automations: Default::default(),
            workflow_runs: Default::default(),
            project_configs: HashMap::new(),
            cut_off: Vec::new(),
        };
        for env in records {
            store.seq = store.seq.max(env.seq);
            store.apply_meta(env.event);
        }
        // Threads that were busy when the process died are not busy now.
        for thread in store.threads.values_mut() {
            if thread.status == ThreadStatus::Running {
                store.cut_off.push(thread.id);
            }
            if thread.status.is_busy() {
                thread.status = ThreadStatus::Idle;
            }
            observe_raw_id(thread.id.0);
        }
        for project in &store.projects {
            observe_raw_id(project.id.0);
        }
        if version < legacy::META_VERSION {
            // Written by an older Orbit: rewrite it in the current layout
            // once, so appends never mix layouts.
            log::info!("migrating {} from schema {version}", store.meta.path.display());
            store.rewrite_meta()?;
        }
        Ok(store)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The threads whose running turn the last process's end cut off, once
    /// (the engine continues them after a restart, `Orchestrator::recover`).
    pub fn take_cut_off(&mut self) -> Vec<ThreadId> {
        let mut threads = std::mem::take(&mut self.cut_off);
        threads.sort();
        threads
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn threads(&self) -> impl Iterator<Item = &Thread> {
        self.threads.values()
    }

    pub fn thread(&self, id: ThreadId) -> Option<&Thread> {
        self.threads.get(&id)
    }

    pub fn defaults(&self) -> &ThreadConfig {
        &self.defaults
    }

    pub fn draft(&self, target: DraftTarget) -> Option<&Draft> {
        self.drafts.get(&target)
    }

    /// Every composer that has a draft, the stash's entries included.
    pub fn draft_targets(&self) -> impl Iterator<Item = DraftTarget> + '_ {
        self.drafts.keys().copied()
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn automations(&self) -> &crate::automations::records::Records {
        &self.automations
    }

    pub fn workflow_runs(&self) -> &crate::workflows::records::Runs {
        &self.workflow_runs
    }

    /// How many stopped runs each workflow keeps (its `skipped_runs_kept`).
    pub fn set_skipped_kept(&mut self, kept: std::collections::HashMap<String, usize>) {
        self.workflow_runs.set_skipped_kept(kept);
    }

    /// A project's configuration; `None` when it was never set.
    pub fn project_config(&self, id: ProjectId) -> Option<&ProjectConfig> {
        self.project_configs.get(&id)
    }

    pub fn snapshot(&self, providers: Vec<ProviderInfo>) -> Snapshot {
        let mut threads: Vec<Thread> = self.threads.values().cloned().collect();
        threads.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        let (automations, automation_runs) = self.automations.snapshot();
        Snapshot {
            epoch: self.epoch,
            seq: self.seq,
            projects: self.projects.clone(),
            threads,
            providers,
            defaults: self.defaults.clone(),
            drafts: self.drafts.iter().map(|(k, v)| (*k, v.clone())).collect(),
            settings: Box::new(self.settings.clone()),
            live: Vec::new(),
            automations,
            automation_runs,
            teams: Default::default(),
            project_configs: self.project_configs.iter().map(|(id, c)| (*id, c.clone())).collect(),
            git: Vec::new(),
            runs: Vec::new(),
            quota: Default::default(),
            plugins: Default::default(),
            // Kept by the engine beside the log (`engine/workspaces/access.rs`).
            project_access: Vec::new(),
            threads_state: Default::default(),
            // The definitions are files the engine reads.
            workflows: Vec::new(),
            workflow_runs: self.workflow_runs.snapshot(),
            // So is each project's setup (`engine/workspaces/setup.rs`).
            ..Default::default()
        }
    }

    fn apply_meta(&mut self, event: Event) {
        match event {
            Event::ProjectUpserted(project) => {
                match self.projects.iter_mut().find(|p| p.id == project.id) {
                    Some(slot) => *slot = *project,
                    None => self.projects.push(*project),
                }
                // A reorder moves projects that exist (a stable sort).
                self.projects.sort_by_key(|p| p.order);
            }
            Event::ProjectRemoved(id) => {
                self.projects.retain(|p| p.id != id);
                self.project_configs.remove(&id);
            }
            Event::ProjectConfigChanged { project, config } => {
                if self.projects.iter().any(|p| p.id == project) {
                    self.project_configs.insert(project, *config);
                }
            }
            Event::ThreadUpserted(thread) => {
                self.threads.insert(thread.id, *thread);
            }
            Event::ThreadRemoved(id) => {
                self.threads.remove(&id);
                self.drafts.remove(&DraftTarget::Thread(id));
            }
            Event::DefaultsChanged(config) => self.defaults = *config,
            Event::DraftSaved { target, draft } => {
                if draft.is_empty() {
                    self.drafts.remove(&target);
                } else {
                    self.drafts.insert(target, *draft);
                }
            }
            Event::SettingsChanged(settings) => self.settings = *settings,
            event @ (Event::AutomationUpserted(_)
            | Event::AutomationRemoved(_)
            | Event::AutomationRun(_)
            | Event::WebhookDelivery(_)) => {
                self.automations.apply(event)
            }
            event @ Event::WorkflowRun(_) => self.workflow_runs.apply(event),
            _ => {}
        }
    }

    /// Persists a durable event and returns its envelope with a fresh
    /// sequence number. Item events go to the thread's own log.
    pub fn commit(&mut self, event: Event) -> io::Result<Envelope> {
        debug_assert!(event.is_durable());
        self.seq += 1;
        let env = Envelope { seq: self.seq, event };
        match &env.event {
            Event::ItemUpserted { thread, item } => {
                let thread = *thread;
                let item = item.clone();
                self.timeline_log(thread)?.append(&TimelineRecord::Upsert((*item).clone()))?;
                if let Some(open) = self.open.get_mut(&thread) {
                    open.timeline.upsert(*item);
                }
                self.maybe_compact_timeline(thread)?;
            }
            Event::ItemRemoved { thread, item } => {
                let (thread, item) = (*thread, *item);
                self.timeline_log(thread)?.append(&TimelineRecord::Remove(item))?;
                if let Some(open) = self.open.get_mut(&thread) {
                    open.timeline.remove(item);
                }
            }
            Event::ThreadRemoved(id) => {
                let id = *id;
                self.meta.append(&env)?;
                self.apply_meta(env.event.clone());
                self.open.remove(&id);
                let _ = fs::remove_file(self.timeline_path(id));
                self.maybe_compact_meta()?;
            }
            _ => {
                self.meta.append(&env)?;
                self.apply_meta(env.event.clone());
                self.maybe_compact_meta()?;
            }
        }
        Ok(env)
    }

    fn timeline_path(&self, id: ThreadId) -> PathBuf {
        self.dir.join("threads").join(format!("{id}.log"))
    }

    fn timeline_log(&mut self, id: ThreadId) -> io::Result<&mut Log> {
        self.load_timeline(id)?;
        Ok(&mut self.open.get_mut(&id).unwrap().log)
    }

    /// Loads a thread's timeline into memory (no-op when already loaded).
    pub fn load_timeline(&mut self, id: ThreadId) -> io::Result<&Timeline> {
        if !self.open.contains_key(&id) {
            let (mut log, records, version) =
                Log::open(&self.timeline_path(id), Some(timeline_header()), legacy::META_VERSION, decode_timeline).map_err(
                    |err| match NewerVersion::is(&err) {
                        true => io::Error::new(
                            io::ErrorKind::InvalidData,
                            "This thread was written by a newer version of Orbit; update Orbit to open it.",
                        ),
                        false => err,
                    },
                )?;
            let mut timeline = Timeline::default();
            for record in records {
                timeline.apply(record);
            }
            if version < legacy::META_VERSION {
                // Written by an older Orbit: rewrite it in the current layout
                // once, so appends never mix layouts.
                let records: Vec<TimelineRecord> = timeline.items.iter().cloned().map(TimelineRecord::Upsert).collect();
                log.rewrite(records.iter())?;
            }
            // A thread that is not running cannot have streaming items: they
            // are leftovers of a turn cut off by a crash or a forced quit.
            let busy = self.threads.get(&id).is_some_and(|t| t.status.is_busy());
            for item in &mut timeline.items {
                observe_raw_id(item.id.0);
                if !busy && item.status == ItemStatus::Streaming {
                    item.status = ItemStatus::Cancelled;
                }
            }
            self.open.insert(id, OpenTimeline { log, timeline });
        }
        Ok(&self.open[&id].timeline)
    }

    pub fn timeline(&self, id: ThreadId) -> Option<&Timeline> {
        self.open.get(&id).map(|o| &o.timeline)
    }

    /// Mutable access for in-memory streaming updates that are not yet
    /// persisted. Call [`Store::commit`] with the final item when it completes.
    pub fn timeline_mut(&mut self, id: ThreadId) -> Option<&mut Timeline> {
        self.open.get_mut(&id).map(|o| &mut o.timeline)
    }

    /// Reads a thread's timeline straight from disk without loading it into
    /// the store (search). Safe to call from any thread.
    pub fn scan_timeline(dir: &Path, id: ThreadId) -> Vec<Item> {
        let path = dir.join("threads").join(format!("{id}.log"));
        let Ok(bytes) = fs::read(&path) else { return Vec::new() };
        let (version, mut reader) = read_timeline(&bytes);
        let mut timeline = Timeline::default();
        while let Ok(record) = reader.next_payload().and_then(|payload| decode_timeline(version, payload)) {
            timeline.apply(record);
        }
        timeline.items
    }

    /// Releases a timeline's memory. Busy threads stay loaded.
    pub fn unload_timeline(&mut self, id: ThreadId) {
        if self.threads.get(&id).is_some_and(|t| !t.status.is_busy()) {
            self.open.remove(&id);
        }
    }

    fn maybe_compact_timeline(&mut self, id: ThreadId) -> io::Result<()> {
        let open = self.open.get_mut(&id).unwrap();
        let live = open.timeline.items.len();
        if open.log.records > 64 && open.log.records > live * 2 {
            let records: Vec<TimelineRecord> =
                open.timeline.items.iter().cloned().map(TimelineRecord::Upsert).collect();
            open.log.rewrite(records.iter())?;
        }
        Ok(())
    }

    fn maybe_compact_meta(&mut self) -> io::Result<()> {
        let live = self.projects.len()
            + self.project_configs.len()
            + self.threads.len()
            + self.drafts.len()
            + self.automations.len()
            + self.workflow_runs.len()
            + 2;
        if self.meta.records > 256 && self.meta.records > live * 4 {
            self.rewrite_meta()?;
        }
        Ok(())
    }

    /// Replaces the meta log with one record per live object, in the
    /// current schema.
    fn rewrite_meta(&mut self) -> io::Result<()> {
        let seq = self.seq;
        let mut records = Vec::with_capacity(self.projects.len() + self.threads.len() + self.drafts.len() + 2);
        for p in &self.projects {
            records.push(Envelope { seq, event: Event::ProjectUpserted(Box::new(p.clone())) });
            if let Some(config) = self.project_configs.get(&p.id) {
                let event = Event::ProjectConfigChanged { project: p.id, config: Box::new(config.clone()) };
                records.push(Envelope { seq, event });
            }
        }
        for t in self.threads.values() {
            records.push(Envelope { seq, event: Event::ThreadUpserted(Box::new(t.clone())) });
        }
        records.push(Envelope { seq, event: Event::DefaultsChanged(Box::new(self.defaults.clone())) });
        records.push(Envelope { seq, event: Event::SettingsChanged(Box::new(self.settings.clone())) });
        for (target, draft) in &self.drafts {
            records.push(Envelope { seq, event: Event::DraftSaved { target: *target, draft: Box::new(draft.clone()) } });
        }
        records.extend(self.automations.records(seq));
        records.extend(self.workflow_runs.records(seq));
        self.meta.rewrite(records.iter())
    }

    /// Flushes logs to stable storage. Called on a timer while dirty and at
    /// shutdown, not on every write.
    pub fn sync(&self) -> io::Result<()> {
        self.meta.sync()?;
        for open in self.open.values() {
            open.log.sync()?;
        }
        Ok(())
    }

    // ── Blobs ────────────────────────────────────────────────────────────

    pub fn blob_path(&self, hash: &str) -> PathBuf {
        self.dir.join("blobs").join(&hash[..2]).join(hash)
    }

    /// Stores `data` once by content hash and returns the attachment record.
    pub fn put_blob(&self, name: String, mime: String, data: &[u8]) -> io::Result<Attachment> {
        Self::put_blob_in(&self.dir, name, mime, data)
    }

    /// [`put_blob`](Self::put_blob) for background tasks that hold only the
    /// data directory.
    pub fn put_blob_in(dir: &Path, name: String, mime: String, data: &[u8]) -> io::Result<Attachment> {
        let hash = blob_hash(data);
        let path = dir.join("blobs").join(&hash[..2]).join(&hash);
        if !path.exists() {
            crate::private_fs::create_dir_all(path.parent().unwrap())?;
            let tmp = path.with_extension("tmp");
            crate::private_fs::write(&tmp, data)?;
            fs::rename(&tmp, &path)?;
        }
        Ok(Attachment { name, mime, hash, size: data.len() as u64 })
    }

    pub fn read_blob(&self, hash: &str) -> io::Result<Vec<u8>> {
        if hash.len() < 3 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad blob hash"));
        }
        fs::read(self.blob_path(hash))
    }

    /// Deletes blobs that no remaining timeline or draft references. Runs
    /// after a thread is deleted; scans logs without keeping them loaded.
    pub fn collect_garbage(&mut self) -> io::Result<usize> {
        let mut referenced = std::collections::HashSet::new();
        for draft in self.drafts.values() {
            referenced.extend(draft.attachments.iter().map(|a| a.hash.clone()));
        }
        let ids: Vec<ThreadId> = self.threads.keys().copied().collect();
        for id in ids {
            let loaded = self.open.contains_key(&id);
            self.load_timeline(id)?;
            for item in self.open[&id].timeline.items() {
                match &item.body {
                    ItemBody::User(m) => referenced.extend(m.attachments.iter().map(|a| a.hash.clone())),
                    ItemBody::Tool(t) => referenced.extend(t.output_blob.clone()),
                    ItemBody::Delivery(d) => referenced.extend(d.attachments.iter().map(|a| a.hash.clone())),
                    _ => {}
                }
            }
            if !loaded {
                self.open.remove(&id);
            }
        }
        let mut removed = 0;
        for shard in fs::read_dir(self.dir.join("blobs"))? {
            let shard = shard?;
            if !shard.file_type()?.is_dir() {
                continue;
            }
            for blob in fs::read_dir(shard.path())? {
                let blob = blob?;
                let name = blob.file_name().to_string_lossy().into_owned();
                if !referenced.contains(&name) {
                    fs::remove_file(blob.path())?;
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: ThreadId) -> Thread {
        Thread { id, title: "Fix the build".into(), ..Default::default() }
    }

    fn text_item(turn: u32, text: &str) -> Item {
        Item {
            id: ItemId::new(),
            turn,
            status: ItemStatus::Done,
            body: ItemBody::Assistant { text: text.into() },
        }
    }

    fn message(turn: u32, text: &str) -> Item {
        Item {
            id: ItemId::new(),
            turn,
            status: ItemStatus::Done,
            body: ItemBody::User(UserMessage { text: text.into(), ..Default::default() }),
        }
    }

    /// `turns` turns of your message and a reply each, through the store.
    fn long_thread(turns: u32) -> (tempfile::TempDir, ThreadId) {
        let dir = tempfile::tempdir().unwrap();
        let id = ThreadId::new();
        let mut store = Store::open(dir.path()).unwrap();
        store.commit(Event::ThreadUpserted(Box::new(thread(id)))).unwrap();
        for turn in 1..=turns {
            for item in [message(turn, &format!("question {turn}")), text_item(turn, &format!("answer {turn}"))] {
                store.commit(Event::ItemUpserted { thread: id, item: Box::new(item) }).unwrap();
            }
        }
        (dir, id)
    }

    fn turns_of(page: &Page) -> Vec<u32> {
        let mut turns: Vec<u32> = page.items.iter().map(|i| i.turn).collect();
        turns.dedup();
        turns
    }

    #[test]
    fn a_page_is_the_newest_whole_turns_and_pages_walk_back_to_the_first() {
        let (dir, id) = long_thread(25);
        let mut store = Store::open(dir.path()).unwrap();
        let timeline = store.load_timeline(id).unwrap();
        let policy = PagePolicy::DEFAULT;
        let tail = timeline.page(None, Reach::Page, policy);
        assert_eq!(turns_of(&tail), (16..=25).collect::<Vec<_>>(), "ten of your turns");
        assert_eq!((tail.first_turn, tail.earlier), (16, true));
        assert_eq!(tail.items, timeline.items()[30..].to_vec(), "in display order");
        let earlier = timeline.page(Some(16), Reach::Page, policy);
        assert_eq!(turns_of(&earlier), (6..=15).collect::<Vec<_>>());
        let first = timeline.page(Some(6), Reach::Page, policy);
        assert_eq!(turns_of(&first), (1..=5).collect::<Vec<_>>());
        assert!(!first.earlier, "nothing before the first turn");
        let none = timeline.page(Some(1), Reach::Page, policy);
        assert_eq!(none, Page { items: Vec::new(), first_turn: 1, earlier: false });
    }

    #[test]
    fn a_page_stops_at_its_item_and_byte_budgets_but_never_splits_a_turn() {
        let (dir, id) = long_thread(25);
        let mut store = Store::open(dir.path()).unwrap();
        let timeline = store.load_timeline(id).unwrap();
        let by_items = timeline.page(None, Reach::Page, PagePolicy { items: 5, ..PagePolicy::DEFAULT });
        assert_eq!(turns_of(&by_items), vec![24, 25], "two whole turns fit five items; a third does not");
        let one = approx_size(&timeline.items()[48]) + approx_size(&timeline.items()[49]);
        let by_bytes = timeline.page(None, Reach::Page, PagePolicy { bytes: one + 1, ..PagePolicy::DEFAULT });
        assert_eq!(turns_of(&by_bytes), vec![25]);
        let tiny = timeline.page(None, Reach::Page, PagePolicy { items: 1, bytes: 1, user_turns: 0 });
        assert_eq!(turns_of(&tiny), vec![25], "a turn larger than the page still comes whole");
        assert_eq!(tiny.items.len(), 2);
    }

    #[test]
    fn a_page_reaches_back_to_an_item_or_to_the_first_turn() {
        let (dir, id) = long_thread(25);
        let mut store = Store::open(dir.path()).unwrap();
        let timeline = store.load_timeline(id).unwrap();
        let hit = timeline.items()[4].id; // turn 3
        let through = timeline.page(Some(16), Reach::Item(hit), PagePolicy::DEFAULT);
        assert_eq!(turns_of(&through), (3..=15).collect::<Vec<_>>());
        assert!(through.earlier);
        let all = timeline.page(Some(16), Reach::All, PagePolicy::DEFAULT);
        assert_eq!(all.items, timeline.items()[..30].to_vec());
        assert!(!all.earlier);
    }

    #[test]
    fn a_queued_message_older_than_its_turn_stays_with_its_turn() {
        // Sent while turn 1 ran: its id is older than turn 1's reply, but it
        // opens turn 2.
        let mut timeline = Timeline::default();
        let first = message(1, "first");
        let queued = message(2, "second");
        let reply = text_item(1, "reply");
        let second_reply = text_item(2, "reply 2");
        for item in [first.clone(), queued.clone(), reply.clone(), second_reply.clone()] {
            timeline.upsert(item);
        }
        let policy = PagePolicy { user_turns: 1, ..PagePolicy::DEFAULT };
        let tail = timeline.page(None, Reach::Page, policy);
        assert_eq!(tail.items, vec![queued, second_reply]);
        let earlier = timeline.page(Some(tail.first_turn), Reach::Page, policy);
        assert_eq!(earlier.items, vec![first, reply]);
    }

    #[test]
    fn state_survives_reopen_and_timelines_load_lazily() {
        let dir = tempfile::tempdir().unwrap();
        let id = ThreadId::new();
        let item = text_item(1, "done");
        {
            let mut store = Store::open(dir.path()).unwrap();
            store.commit(Event::ThreadUpserted(Box::new(thread(id)))).unwrap();
            store.commit(Event::ItemUpserted { thread: id, item: Box::new(item.clone()) }).unwrap();
            store.unload_timeline(id);
            assert!(store.timeline(id).is_none());
        }
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(store.thread(id).unwrap().title, "Fix the build");
        assert!(store.timeline(id).is_none(), "timeline must not load at startup");
        assert_eq!(store.load_timeline(id).unwrap().items(), &[item]);
    }

    #[test]
    fn settings_survive_reopen_and_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        settings.appearance.ui_scale = 125;
        settings.provider_mut(ProviderKind::Claude).binary = "/opt/claude/bin/claude".into();
        {
            let mut store = Store::open(dir.path()).unwrap();
            store.commit(Event::SettingsChanged(Box::new(settings.clone()))).unwrap();
            // Enough unrelated records to force a meta-log rewrite.
            let id = ThreadId::new();
            for n in 0..300 {
                let mut t = thread(id);
                t.turns = n;
                store.commit(Event::ThreadUpserted(Box::new(t))).unwrap();
            }
            assert!(store.meta.records < 300, "the meta log was compacted");
        }
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.settings(), &settings);
        assert_eq!(*store.snapshot(Vec::new()).settings, settings);
    }

    #[test]
    fn torn_write_is_truncated_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let id = ThreadId::new();
        {
            let mut store = Store::open(dir.path()).unwrap();
            store.commit(Event::ThreadUpserted(Box::new(thread(id)))).unwrap();
        }
        let meta = dir.path().join("meta.log");
        let mut bytes = fs::read(&meta).unwrap();
        bytes.extend_from_slice(&[9, 0, 0, 0, 1, 2]); // half a frame
        fs::write(&meta, &bytes).unwrap();

        let mut store = Store::open(dir.path()).unwrap();
        assert!(store.thread(id).is_some());
        store.commit(Event::ThreadUpserted(Box::new(Thread { title: "Renamed".into(), ..thread(id) }))).unwrap();
        drop(store);
        assert_eq!(Store::open(dir.path()).unwrap().thread(id).unwrap().title, "Renamed");
    }

    #[test]
    fn rewriting_one_item_compacts_instead_of_growing() {
        let dir = tempfile::tempdir().unwrap();
        let id = ThreadId::new();
        let mut store = Store::open(dir.path()).unwrap();
        store.commit(Event::ThreadUpserted(Box::new(thread(id)))).unwrap();
        let mut item = text_item(1, "");
        for i in 0..1_000 {
            item.body = ItemBody::Assistant { text: "x".repeat(i) };
            store.commit(Event::ItemUpserted { thread: id, item: Box::new(item.clone()) }).unwrap();
        }
        let size = fs::metadata(store.timeline_path(id)).unwrap().len();
        assert!(size < 200_000, "log grew to {size} bytes");
        assert_eq!(store.load_timeline(id).unwrap().items().len(), 1);
    }

    #[test]
    fn deleting_a_thread_removes_its_log_and_unreferenced_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let id = ThreadId::new();
        let mut store = Store::open(dir.path()).unwrap();
        store.commit(Event::ThreadUpserted(Box::new(thread(id)))).unwrap();
        let blob = store.put_blob("a.png".into(), "image/png".into(), b"pixels").unwrap();
        let again = store.put_blob("b.png".into(), "image/png".into(), b"pixels").unwrap();
        assert_eq!(blob.hash, again.hash, "identical content is stored once");
        let msg = Item {
            id: ItemId::new(),
            turn: 1,
            status: ItemStatus::Done,
            body: ItemBody::User(UserMessage { text: "look".into(), attachments: vec![blob.clone()], steer: false }),
        };
        store.commit(Event::ItemUpserted { thread: id, item: Box::new(msg) }).unwrap();
        assert_eq!(store.collect_garbage().unwrap(), 0);

        store.commit(Event::ThreadRemoved(id)).unwrap();
        assert!(!store.timeline_path(id).exists());
        assert_eq!(store.collect_garbage().unwrap(), 1);
        assert!(store.read_blob(&blob.hash).is_err());
    }

    #[test]
    fn drafts_survive_reopen_keep_their_blobs_and_go_with_their_thread() {
        let dir = tempfile::tempdir().unwrap();
        let id = ThreadId::new();
        let blob;
        {
            let mut store = Store::open(dir.path()).unwrap();
            store.commit(Event::ThreadUpserted(Box::new(thread(id)))).unwrap();
            blob = store.put_blob("notes.txt".into(), "text/plain".into(), b"half a thought").unwrap();
            let draft = Draft { text: "Refactor the".into(), attachments: vec![blob.clone()], updated_ms: 1 };
            store.commit(Event::DraftSaved { target: DraftTarget::Thread(id), draft: Box::new(draft) }).unwrap();
            let home = Draft { text: "New idea".into(), ..Default::default() };
            store.commit(Event::DraftSaved { target: DraftTarget::Home, draft: Box::new(home) }).unwrap();
            assert_eq!(store.collect_garbage().unwrap(), 0, "a draft keeps its attachments");
        }
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(store.draft(DraftTarget::Thread(id)).unwrap().text, "Refactor the");
        assert_eq!(store.draft(DraftTarget::Home).unwrap().text, "New idea");
        assert_eq!(store.snapshot(Vec::new()).drafts.len(), 2);
        store.commit(Event::DraftSaved { target: DraftTarget::Home, draft: Box::new(Draft::default()) }).unwrap();
        assert!(store.draft(DraftTarget::Home).is_none(), "an empty draft removes it");
        store.commit(Event::ThreadRemoved(id)).unwrap();
        assert!(store.draft(DraftTarget::Thread(id)).is_none());
        assert_eq!(store.collect_garbage().unwrap(), 1);
        assert!(store.read_blob(&blob.hash).is_err());
    }

    #[test]
    fn streaming_leftovers_of_a_crash_load_as_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let id = ThreadId::new();
        {
            let mut store = Store::open(dir.path()).unwrap();
            store.commit(Event::ThreadUpserted(Box::new(Thread { status: ThreadStatus::Running, ..thread(id) }))).unwrap();
            let item = Item { status: ItemStatus::Streaming, ..text_item(1, "half a reply") };
            store.commit(Event::ItemUpserted { thread: id, item: Box::new(item) }).unwrap();
        }
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(store.load_timeline(id).unwrap().items()[0].status, ItemStatus::Cancelled);
    }

    /// A copy of a data folder written by an older Orbit (fixtures produced
    /// by that version's own `Store`).
    fn fixture(name: &str) -> tempfile::TempDir {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("threads")).unwrap();
        fs::copy(src.join("meta.log"), dir.path().join("meta.log")).unwrap();
        if let Ok(entries) = fs::read_dir(src.join("threads")) {
            for entry in entries.flatten() {
                fs::copy(entry.path(), dir.path().join("threads").join(entry.file_name())).unwrap();
            }
        }
        dir
    }

    #[test]
    fn the_first_data_folder_layout_opens_and_is_migrated_once() {
        let dir = fixture("store-v1");
        let codex = ThreadId(0x2222);
        {
            let mut store = Store::open(dir.path()).unwrap();
            let thread = store.thread(codex).expect("thread survives").clone();
            assert_eq!(thread.title, "Fix the build");
            assert_eq!(thread.config.provider, ProviderKind::Codex);
            assert_eq!(thread.config.instance_id(), "codex");
            assert_eq!(thread.config.model, "gpt-5.1-codex");
            assert_eq!((thread.config.mode, thread.config.access), (Mode::Plan, Access::AutoEdit));
            assert_eq!(thread.session.as_deref(), Some("thr_abc"));
            assert_eq!(store.thread(ThreadId(0x3333)).unwrap().config.provider, ProviderKind::Claude);
            assert_eq!(store.defaults().provider, ProviderKind::Codex);
            assert_eq!(store.projects()[0].base_branch.as_deref(), Some("main"));
            let items = store.load_timeline(codex).unwrap().items().to_vec();
            assert_eq!(items.len(), 3);
            assert_eq!(items[1].body, ItemBody::Assistant { text: "Fixed the missing import.".into() });
            // New writes land in the migrated log.
            let config = ThreadConfig { instance: "codex-work".into(), ..thread.config.clone() };
            store.commit(Event::ThreadUpserted(Box::new(Thread { config, ..thread }))).unwrap();
        }
        let bytes = fs::read(dir.path().join("meta.log")).unwrap();
        let first = FrameReader::new(&bytes).next_payload().unwrap().to_vec();
        assert!(first.starts_with(META_MAGIC), "the migrated log starts with its version");
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.thread(codex).unwrap().config.instance_id(), "codex-work");
        assert_eq!(store.threads().count(), 2);
    }

    #[test]
    fn a_data_folder_with_settings_but_no_version_opens() {
        let dir = fixture("store-v1-settings");
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.thread(ThreadId(0x4444)).unwrap().config.provider, ProviderKind::Codex);
        let settings = store.settings();
        assert_eq!(settings.appearance.ui_scale, 125);
        assert_eq!(settings.provider(ProviderKind::Claude).binary, "/opt/claude");
        assert_eq!(settings.provider(ProviderKind::Codex).env[0].value, "/home/u/.codex-work");
        assert_eq!(settings.provider(ProviderKind::Claude).env[0].name, "CLAUDE_CONFIG_DIR");
    }

    #[test]
    fn a_version_2_data_folder_opens_and_then_keeps_drafts() {
        // Written by the schema-2 Store (provider instances, before drafts).
        let dir = fixture("store-v2");
        let id = ThreadId(0x5555);
        {
            let mut store = Store::open(dir.path()).unwrap();
            let thread = store.thread(id).expect("thread survives").clone();
            assert_eq!(thread.title, "Queue the migration");
            assert_eq!((thread.config.provider, thread.config.instance_id()), (ProviderKind::Codex, "codex-work"));
            assert_eq!(thread.session.as_deref(), Some("thr_v2"));
            assert_eq!(store.defaults().instance_id(), "codex-work");
            assert_eq!(store.settings().appearance.ui_scale, 110);
            assert_eq!(store.projects()[0].name, "orbit");
            let items = store.load_timeline(id).unwrap().items().to_vec();
            assert_eq!(items.len(), 1);
            assert!(matches!(&items[0].body, ItemBody::User(m) if m.text == "Plan the migration"));
            assert!(store.draft(DraftTarget::Thread(id)).is_none());
            let draft = Draft { text: "Then the rollback".into(), ..Default::default() };
            store.commit(Event::DraftSaved { target: DraftTarget::Thread(id), draft: Box::new(draft) }).unwrap();
        }
        let bytes = fs::read(dir.path().join("meta.log")).unwrap();
        let first = FrameReader::new(&bytes).next_payload().unwrap().to_vec();
        assert_eq!(header_version(&first), legacy::META_VERSION, "migrated to the current schema");
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.draft(DraftTarget::Thread(id)).unwrap().text, "Then the rollback");
        assert_eq!(store.thread(id).unwrap().config.instance_id(), "codex-work");
    }

    /// Settings as schemas 4 and 5 wrote them (before the session and
    /// maintenance sections).
    fn v5_settings(ui_scale: u16) -> legacy::v5::Settings {
        let a = AppearanceSettings { ui_scale, ..Default::default() };
        legacy::v5::Settings {
            general: legacy::v6::GeneralSettings { confirm_delete: true },
            appearance: legacy::v5::AppearanceSettings {
                mode: a.mode,
                light_theme: a.light_theme,
                dark_theme: "Tokyo Night".into(),
                ui_scale: a.ui_scale,
                code_font_size: a.code_font_size,
                chat_width: a.chat_width,
                motion: a.motion,
                clock: a.clock,
            },
            composer: Default::default(),
            agents: Default::default(),
            workspace: Default::default(),
            review: Default::default(),
            notifications: Default::default(),
            advanced: Default::default(),
        }
    }

    /// Schema 4 was the last written in bitcode. Opening such a folder
    /// migrates the meta log and, when a thread is opened, its timeline to
    /// the current schema; both read back after.
    #[test]
    fn a_version_4_bitcode_data_folder_migrates_to_wincode() {
        migrates_from(legacy::LAST_BITCODE_VERSION, bitcode::encode, bitcode::encode);
    }

    /// Schema 5 was wincode without the session and maintenance settings,
    /// which arrive with their defaults.
    #[test]
    fn a_version_5_data_folder_gains_the_session_and_maintenance_settings() {
        migrates_from(5, orbit_proto::codec::encode, orbit_proto::codec::encode);
    }

    fn migrates_from(
        version: u32,
        encode_env: impl Fn(&legacy::v5::Envelope) -> Vec<u8>,
        encode_rec: impl Fn(&TimelineRecordV5) -> Vec<u8>,
    ) {
        use legacy::v5::{Envelope, Event};
        let dir = tempfile::tempdir().unwrap();
        let (project, id) = (ProjectId(0x44), ThreadId(0x4444));
        let question = legacy::v5::RequestKind::Question {
            question: "Which database?".into(),
            options: vec![legacy::v5::QuestionOption { label: "Postgres".into(), description: "Relational".into() }],
            multi_select: false,
        };
        let thread = legacy::v5::Thread {
            id,
            project: Some(project),
            title: "Bitcode era".into(),
            config: Default::default(),
            workspace: Default::default(),
            status: ThreadStatus::Waiting,
            created_ms: 1,
            updated_ms: 2,
            session: None,
            parent: None,
            archived: false,
            pinned: true,
            unread: false,
            usage: Default::default(),
            turns: 2,
            queued: 0,
            pending: vec![legacy::v5::PendingRequest {
                item: ItemId(0x98),
                request: legacy::v5::AgentRequest {
                    id: RequestId(5),
                    provider_ref: "q".into(),
                    kind: question,
                    resolution: None,
                },
                created_ms: 3,
            }],
            settled_ms: None,
            snoozed_until: None,
            woke: false,
        };
        let settings = v5_settings(125);
        let mut meta = Vec::new();
        let mut header = META_MAGIC.to_vec();
        header.extend_from_slice(&version.to_le_bytes());
        write_raw_frame(&header, &mut meta);
        let project_record = Project {
            id: project,
            name: "orbit".into(),
            path: "C:/code/orbit".into(),
            order: 0,
            scripts: Default::default(),
            base_branch: Some("main".into()),
        };
        for (seq, event) in [
            (1, Event::ProjectUpserted(Box::new(project_record))),
            (2, Event::ThreadUpserted(Box::new(thread))),
            (3, Event::SettingsChanged(Box::new(settings))),
        ] {
            write_raw_frame(&encode_env(&Envelope { seq, event }), &mut meta);
        }
        fs::write(dir.path().join("meta.log"), &meta).unwrap();
        fs::create_dir_all(dir.path().join("threads")).unwrap();
        let mut timeline = Vec::new();
        let mut header = TIMELINE_MAGIC.to_vec();
        header.extend_from_slice(&version.to_le_bytes());
        write_raw_frame(&header, &mut timeline);
        let old_item = legacy::v5::Item {
            id: ItemId(0x99),
            turn: 1,
            status: ItemStatus::Done,
            body: legacy::v5::ItemBody::Assistant { text: "Written by bitcode".into() },
        };
        write_raw_frame(&encode_rec(&TimelineRecordV5::Upsert(old_item.clone())), &mut timeline);
        let item: Item = old_item.into();
        let log = dir.path().join("threads").join(format!("{id}.log"));
        fs::write(&log, &timeline).unwrap();

        let check = |store: &mut Store| {
            let thread = store.thread(id).unwrap();
            assert_eq!((thread.title.as_str(), thread.pinned, thread.side), ("Bitcode era", true, false));
            assert!(thread.links.is_empty());
            let RequestKind::Question { header, options, .. } = &thread.pending[0].request.kind else { panic!() };
            assert_eq!(header, "");
            assert_eq!(options, &[QuestionOption::new("Postgres", "Relational")]);
            assert!(thread.pending[0].request.choices.is_empty());
            assert_eq!(store.projects()[0].base_branch.as_deref(), Some("main"));
            assert_eq!(store.settings().appearance.ui_scale, 125);
            assert_eq!(store.settings().appearance.dark_theme, "Tokyo Night");
            assert_eq!(store.settings().appearance.terminal_font_size, 0);
            assert_eq!(store.settings().sessions, SessionSettings::default());
            assert_eq!(store.settings().maintenance, MaintenanceSettings::default());
            assert_eq!(store.load_timeline(id).unwrap().items(), std::slice::from_ref(&item));
        };
        check(&mut Store::open(dir.path()).unwrap());
        for path in [dir.path().join("meta.log"), log.clone()] {
            let bytes = fs::read(&path).unwrap();
            let first = FrameReader::new(&bytes).next_payload().unwrap().to_vec();
            assert_eq!(header_version(&first), legacy::META_VERSION, "{} migrated", path.display());
        }
        check(&mut Store::open(dir.path()).unwrap());
    }

    #[test]
    fn a_version_3_data_folder_keeps_its_questions_and_gains_option_descriptions() {
        use legacy::v3;
        // Written the way the schema-3 Store wrote it: a versioned meta log,
        // and a timeline log without a header.
        let dir = tempfile::tempdir().unwrap();
        let id = ThreadId(0x6666);
        let question = v3::AgentRequest {
            id: RequestId(0x77),
            provider_ref: "toolu_q".into(),
            kind: v3::RequestKind::Question {
                question: "Which database?".into(),
                options: vec!["Postgres".into(), "SQLite".into()],
                multi_select: true,
            },
            resolution: None,
        };
        let t = Thread::default();
        let thread = v3::Thread {
            id,
            project: None,
            title: "Pick a database".into(),
            config: t.config,
            workspace: t.workspace,
            status: ThreadStatus::Waiting,
            created_ms: 1,
            updated_ms: 2,
            session: Some("s".into()),
            parent: None,
            archived: false,
            pinned: false,
            unread: false,
            usage: t.usage,
            turns: 1,
            queued: 0,
            pending: vec![v3::PendingRequest { item: ItemId(0x88), request: question.clone(), created_ms: 3 }],
            settled_ms: None,
            snoozed_until: None,
            woke: false,
        };
        let mut meta = Vec::new();
        let mut header = META_MAGIC.to_vec();
        header.extend_from_slice(&3u32.to_le_bytes());
        write_raw_frame(&header, &mut meta);
        write_raw_frame(&bitcode::encode(&v3::Envelope { seq: 1, event: v3::Event::ThreadUpserted(thread) }), &mut meta);
        fs::write(dir.path().join("meta.log"), &meta).unwrap();
        fs::create_dir_all(dir.path().join("threads")).unwrap();
        let mut timeline = Vec::new();
        let user = v3::Item {
            id: ItemId(0x87),
            turn: 1,
            status: ItemStatus::Done,
            body: v3::ItemBody::User(UserMessage { text: "Set up storage".into(), ..Default::default() }),
        };
        write_raw_frame(&bitcode::encode(&TimelineRecordV3::Upsert(user)), &mut timeline);
        let asked = v3::Item { id: ItemId(0x88), turn: 1, status: ItemStatus::Done, body: v3::ItemBody::Request(question) };
        write_raw_frame(&bitcode::encode(&TimelineRecordV3::Upsert(asked)), &mut timeline);
        let log = dir.path().join("threads").join(format!("{id}.log"));
        fs::write(&log, &timeline).unwrap();

        let labels = |kind: &RequestKind| match kind {
            RequestKind::Question { options, multi_select: true, .. } => {
                options.iter().map(|o| (o.label.clone(), o.description.clone())).collect::<Vec<_>>()
            }
            other => panic!("{other:?}"),
        };
        let expected = vec![("Postgres".to_owned(), String::new()), ("SQLite".to_owned(), String::new())];
        // Search reads the old log without loading it.
        let scanned = Store::scan_timeline(dir.path(), id);
        assert!(matches!(&scanned[1].body, ItemBody::Request(r) if labels(&r.kind) == expected));
        {
            let mut store = Store::open(dir.path()).unwrap();
            assert_eq!(labels(&store.thread(id).unwrap().pending[0].request.kind), expected);
            let items = store.load_timeline(id).unwrap().items().to_vec();
            assert_eq!(items.len(), 2);
            assert!(matches!(&items[1].body, ItemBody::Request(r) if labels(&r.kind) == expected));
            // A new item with a described option lands in the migrated log.
            let kind = RequestKind::Question {
                header: String::new(),
                question: "Which cache?".into(),
                options: vec![QuestionOption::new("Redis", "In memory, shared across workers")],
                multi_select: true,
            };
            let request = AgentRequest { id: RequestId(0x99), provider_ref: "toolu_r".into(), kind, resolution: None, choices: Vec::new() };
            let item = Item { id: ItemId(0x89), turn: 1, status: ItemStatus::Done, body: ItemBody::Request(request) };
            store.commit(Event::ItemUpserted { thread: id, item: Box::new(item) }).unwrap();
        }
        let bytes = fs::read(&log).unwrap();
        assert_eq!(read_timeline(&bytes).0, legacy::META_VERSION, "the timeline log is migrated and versioned");
        let bytes = fs::read(dir.path().join("meta.log")).unwrap();
        assert_eq!(header_version(FrameReader::new(&bytes).next_payload().unwrap()), legacy::META_VERSION);
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(labels(&store.thread(id).unwrap().pending[0].request.kind), expected);
        let items = store.load_timeline(id).unwrap().items().to_vec();
        assert_eq!(items.len(), 3);
        assert!(matches!(&items[2].body, ItemBody::Request(r) if labels(&r.kind) == vec![("Redis".to_owned(), "In memory, shared across workers".to_owned())]));
        assert_eq!(Store::scan_timeline(dir.path(), id).len(), 3);
    }

    /// A newer Orbit's log: its header, then a well-formed frame whose
    /// payload this Orbit's decoder cannot read.
    fn newer_log(magic: &[u8]) -> Vec<u8> {
        let mut header = magic.to_vec();
        header.extend_from_slice(&(legacy::META_VERSION + 1).to_le_bytes());
        let mut bytes = Vec::new();
        write_raw_frame(&header, &mut bytes);
        write_raw_frame(&[0xff; 24], &mut bytes);
        bytes
    }

    #[test]
    fn a_log_from_a_newer_orbit_is_refused_not_truncated() {
        // The header alone.
        let dir = tempfile::tempdir().unwrap();
        let mut header = META_MAGIC.to_vec();
        header.extend_from_slice(&(legacy::META_VERSION + 1).to_le_bytes());
        let mut bytes = Vec::new();
        write_raw_frame(&header, &mut bytes);
        fs::write(dir.path().join("meta.log"), &bytes).unwrap();
        assert!(Store::open(dir.path()).is_err());
        assert_eq!(fs::read(dir.path().join("meta.log")).unwrap(), bytes);
    }

    #[test]
    fn a_newer_metadata_log_with_records_is_refused_before_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = newer_log(META_MAGIC);
        assert!(legacy::decode_envelope(legacy::META_VERSION, &[0xff; 24]).is_err(), "the payload must be unreadable here");
        fs::write(dir.path().join("meta.log"), &bytes).unwrap();
        let err = Store::open(dir.path()).err().expect("a newer metadata log is refused");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("newer version of Orbit"), "{err}");
        assert_eq!(fs::read(dir.path().join("meta.log")).unwrap(), bytes, "the log is left byte for byte");
    }

    #[test]
    fn a_newer_timeline_log_with_records_is_refused_before_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let id = ThreadId::new();
        let bytes = newer_log(TIMELINE_MAGIC);
        assert!(decode_timeline(legacy::META_VERSION, &[0xff; 24]).is_err(), "the payload must be unreadable here");
        let path = store.timeline_path(id);
        fs::write(&path, &bytes).unwrap();
        let err = store.load_timeline(id).err().expect("a newer timeline log is refused");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("newer version of Orbit"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), bytes, "the log is left byte for byte");
    }

    #[test]
    fn a_data_folder_has_one_owner() {
        let dir = tempfile::tempdir().unwrap();
        let first = Store::open(dir.path()).unwrap();
        let second = Store::open(dir.path());
        assert!(second.is_err(), "a second engine must not share the folder");
        drop(first);
        assert!(Store::open(dir.path()).is_ok(), "the lock is released with the store");
    }

    /// Another handle on the lock file's open file (here a duplicate; on
    /// Linux, the copy a child forked by another thread holds until it
    /// execs) must not keep the folder locked once the store is gone.
    #[test]
    fn the_lock_is_released_while_another_handle_on_it_lives() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let duplicate = store._lock.0.try_clone().unwrap();
        drop(store);
        let reopened = Store::open(dir.path());
        assert!(reopened.is_ok(), "{:?}", reopened.err());
        drop(duplicate);
    }

    /// The same with a real fork: a child that is slow to reach `exec`
    /// holds a copy of every descriptor meanwhile, as other tests' git and
    /// agent processes do on CI.
    #[cfg(unix)]
    #[test]
    fn a_child_forked_before_a_restart_does_not_hold_the_folder() {
        use std::os::unix::process::CommandExt as _;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (forked, is_forked) = std::sync::mpsc::channel();
        let child = std::thread::spawn(move || {
            let mut cmd = std::process::Command::new("true");
            // SAFETY: only async-signal-safe calls (nanosleep) between
            // fork and exec.
            unsafe {
                cmd.pre_exec(|| {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    Ok(())
                });
            }
            let _ = forked.send(());
            cmd.status()
        });
        is_forked.recv().unwrap();
        // `status` forks right after the send; give it time to.
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(store);
        let reopened = Store::open(dir.path());
        assert!(reopened.is_ok(), "{:?}", reopened.err());
        child.join().unwrap().unwrap();
    }
}
