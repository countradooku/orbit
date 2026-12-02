//! The app's state: the client core (`orbit-mobile`) and the signals the
//! screens read, kept current by tasks that drain the core's streams on the
//! engine thread. Only the core speaks to the host; the screens call its
//! command methods and read these signals.

use std::path::PathBuf;
use std::sync::Arc;

use nsh_core::prelude::*;
use nsh_core::platform::Os;
use nsh_core::storage::Storage;
use orbit_mobile::*;

/// Where the app keeps its encrypted cache, under NSH's data directory.
const CACHE_FOLDER: &str = "orbit";
/// The storage key of the cache's key (hex).
const KEY_ENTRY: &str = "orbit.cache-key";
/// Tests and development builds point the app at another folder with this.
pub const DATA_DIR_ENV: &str = "ORBIT_MOBILE_DATA";

/// Everything the screens share. `Copy`: signals are handles, and the core
/// is behind an `Arc`.
#[derive(Clone)]
pub struct Store {
    /// `None` when the core could not open (the reason is in `fatal`).
    pub core: Option<Arc<OrbitCore>>,
    pub fatal: Signal<Option<String>>,
    pub hosts: Signal<Vec<HostSummary>>,
    pub connection: Signal<ConnectionState>,
    pub threads: Signal<Vec<ThreadRow>>,
    pub projects: Signal<Vec<ProjectRow>>,
    pub from_cache: Signal<bool>,
    pub inbox: Signal<Vec<InboxItem>>,
    /// A failure of something the user asked for, shown briefly.
    pub notice: Signal<Option<String>>,
    /// The pairing form (a link that opens the app fills it).
    pub pair: crate::pair::PairForm,
}

impl Store {
    /// The store of the running app (provided by the root).
    pub fn get() -> Store {
        use_context::<Store>().expect("the root provides the store")
    }

    /// Opens the core on the app's data folder and starts reading its
    /// streams. Call once, from the root component.
    pub fn open() -> Store {
        let disconnected = ConnectionState {
            host_id: None,
            phase: ConnectionPhase::Offline,
            reason: String::new(),
            problem: ConnectionProblem::None,
            fix: String::new(),
        };
        let mut store = Store {
            core: None,
            fatal: signal(None),
            hosts: signal(Vec::new()),
            connection: signal(disconnected),
            threads: signal(Vec::new()),
            projects: signal(Vec::new()),
            from_cache: signal(false),
            inbox: signal(Vec::new()),
            notice: signal(None),
            pair: crate::pair::PairForm::new(),
        };
        match open_core() {
            Ok(core) => {
                let core = Arc::new(core);
                store.core = Some(core.clone());
                store.listen(&core);
                store.refresh_hosts();
                // Start on the most recently used host.
                if let Some(first) = core.hosts().first() {
                    let _ = core.connect(first.id.clone());
                }
            }
            Err(error) => store.fatal.set(Some(error)),
        }
        store
    }

    /// The core; panics when it did not open (screens that need it are
    /// only shown when it did).
    pub fn core(&self) -> Arc<OrbitCore> {
        self.core.clone().expect("the core is open")
    }

    /// Reads the hosts and their summaries again.
    pub fn refresh_hosts(&self) {
        if let Some(core) = &self.core {
            self.hosts.set(core.host_summaries());
        }
    }

    /// Shows `message` briefly.
    pub fn say(&self, message: impl Into<String>) {
        self.notice.set(Some(message.into()));
    }

    /// Drains each of the core's streams into the signals, on the engine
    /// thread: the core never calls into the UI.
    fn listen(&self, core: &Arc<OrbitCore>) {
        let store = self.clone();
        let connection = core.connection_updates();
        spawn(async move {
            while let Some(state) = connection.next().await {
                let host_changed = store.connection.with_untracked(|c| c.host_id != state.host_id || c.phase != state.phase);
                store.connection.set(state);
                if host_changed {
                    store.refresh_hosts();
                }
            }
        });

        let store = self.clone();
        let threads = core.thread_updates();
        spawn(async move {
            while let Some(diff) = threads.next().await {
                store.apply_threads(diff);
                store.refresh_hosts();
            }
        });

        let store = self.clone();
        let inbox = core.inbox_updates();
        spawn(async move {
            while let Some(update) = inbox.next().await {
                store.inbox.set(update.items);
            }
        });

        let store = self.clone();
        let notices = core.notices();
        spawn(async move {
            while let Some(notice) = notices.next().await {
                store.say(notice.message);
            }
        });
    }

    fn apply_threads(&self, diff: ThreadListDiff) {
        if let Some(projects) = diff.projects {
            self.projects.set(projects);
        }
        self.from_cache.set(diff.from_cache);
        self.threads.update(|rows| apply_thread_diff(rows, diff.reset, diff.upserted, &diff.removed));
    }
}

/// Applies a thread-list diff to `rows`, keeping the list's order.
pub fn apply_thread_diff(rows: &mut Vec<ThreadRow>, reset: bool, upserted: Vec<ThreadRow>, removed: &[u64]) {
    if reset {
        rows.clear();
    }
    rows.retain(|r| !removed.contains(&r.id));
    for row in upserted {
        match rows.iter_mut().find(|r| r.id == row.id) {
            Some(existing) => *existing = row,
            None => rows.push(row),
        }
    }
    sort_rows(rows);
}

/// The app's data folder: `$ORBIT_MOBILE_DATA`, else NSH's data directory.
/// else (a host that keeps no files for the app, such as a headless test
/// runner) a temporary folder for this run.
fn data_folder() -> PathBuf {
    let dir = std::env::var_os(DATA_DIR_ENV)
        .map(PathBuf::from)
        .or_else(data_dir)
        .unwrap_or_else(|| std::env::temp_dir().join(format!("orbit-mobile-{}", std::process::id())));
    dir.join(CACHE_FOLDER)
}

/// The cache's key, made on first run and kept in the app's private
/// storage (`storage.json` in its sandboxed data directory).
fn cache_key() -> Result<Vec<u8>, String> {
    if let Some(hex) = Storage::get_item(KEY_ENTRY)
        && let Some(key) = from_hex(&hex)
        && key.len() == 32
    {
        return Ok(key);
    }
    let key = new_cache_key();
    Storage::set_item(KEY_ENTRY, to_hex(&key)).map_err(|_| "This device has no room to keep Orbit’s settings.".to_owned())?;
    Ok(key)
}

fn open_core() -> Result<OrbitCore, String> {
    let folder = data_folder();
    std::fs::create_dir_all(&folder).map_err(|e| format!("Orbit couldn’t make its folder: {e}"))?;
    let key = cache_key()?;
    OrbitCore::new(folder.to_string_lossy().into_owned(), key).map_err(|e| e.message)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

/// What this device calls itself to the host.
pub fn device_name() -> String {
    match os() {
        Os::Ios => "iPhone".to_owned(),
        Os::Android => "Android phone".to_owned(),
        _ => "Phone".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, section: ThreadSection, updated_ms: u64) -> ThreadRow {
        ThreadRow {
            id,
            project: None,
            title: format!("T{id}"),
            section,
            glyph: ThreadGlyph::Idle,
            status_label: String::new(),
            unread: false,
            pinned: false,
            pending: 0,
            queued: 0,
            updated_ms,
            parent: None,
            snoozed_until: None,
        }
    }

    #[test]
    fn diffs_replace_change_and_remove_rows_in_order() {
        let mut rows = Vec::new();
        apply_thread_diff(&mut rows, true, vec![row(1, ThreadSection::Active, 1), row(2, ThreadSection::Active, 2)], &[]);
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![2, 1]);
        apply_thread_diff(&mut rows, false, vec![row(1, ThreadSection::NeedsYou, 1)], &[2]);
        assert_eq!(rows.iter().map(|r| (r.id, r.section)).collect::<Vec<_>>(), vec![(1, ThreadSection::NeedsYou)]);
    }

    #[test]
    fn keys_round_trip_through_hex() {
        let key = vec![0, 1, 0xab, 0xff];
        assert_eq!(from_hex(&to_hex(&key)), Some(key));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
    }
}
