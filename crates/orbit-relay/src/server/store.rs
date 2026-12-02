//! What the relay keeps between restarts: drop boxes, the deliveries they
//! hold, and which host claimed each guest link. One JSON file, rewritten
//! (atomically) on every change; a relay holds little.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::api::{BoxKind, BoxSpec, InboxItem};

pub const FILE: &str = "relay-state.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct BoxRecord {
    owner: String,
    kind: BoxKind,
    label: String,
    created_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Held {
    owner: String,
    item: InboxItem,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    boxes: HashMap<String, BoxRecord>,
    held: Vec<Held>,
    /// Guest link id → the host (token digest) that claimed it.
    tunnels: HashMap<String, String>,
    next_id: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DropError {
    /// No such box.
    Unknown,
    /// The host's queue is full; the sender should retry later.
    Full,
}

pub struct Store {
    path: PathBuf,
    state: State,
    /// Most items held per host.
    pub max_held: usize,
    /// How long an item is held.
    pub hold_ms: u64,
}

impl Store {
    pub fn open(dir: &Path, max_held: usize, hold_ms: u64) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(FILE);
        let state = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
                log::warn!("{} is damaged ({err}); starting empty", path.display());
                State::default()
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(err) => return Err(err),
        };
        Ok(Self { path, state, max_held, hold_ms })
    }

    fn save(&self) {
        let write = || -> std::io::Result<()> {
            let tmp = self.path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(&self.state).map_err(std::io::Error::other)?)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
            }
            std::fs::rename(&tmp, &self.path)
        };
        if let Err(err) = write() {
            log::warn!("couldn't save {}: {err}", self.path.display());
        }
    }

    /// Opens (or relabels) a box for `owner`. Refused when another host
    /// holds that id.
    pub fn open_box(&mut self, id: &str, owner: &str, spec: BoxSpec, now_ms: u64) -> bool {
        match self.state.boxes.get_mut(id) {
            Some(existing) if existing.owner != owner => return false,
            Some(existing) => {
                existing.kind = spec.kind;
                existing.label = spec.label;
            }
            None => {
                self.state.boxes.insert(
                    id.to_owned(),
                    BoxRecord { owner: owner.to_owned(), kind: spec.kind, label: spec.label, created_ms: now_ms },
                );
            }
        }
        self.save();
        true
    }

    /// Closes a box and drops what it holds. `false` when it isn't the
    /// owner's.
    pub fn close_box(&mut self, id: &str, owner: &str) -> bool {
        if self.state.boxes.get(id).is_none_or(|b| b.owner != owner) {
            return false;
        }
        self.state.boxes.remove(id);
        self.state.held.retain(|h| h.item.box_id != id);
        self.save();
        true
    }

    /// Holds a delivery for the box's host.
    pub fn drop_into(&mut self, id: &str, headers: Vec<(String, String)>, body: String, now_ms: u64) -> Result<u64, DropError> {
        self.expire(now_ms);
        let record = self.state.boxes.get(id).ok_or(DropError::Unknown)?.clone();
        if self.state.held.iter().filter(|h| h.owner == record.owner).count() >= self.max_held {
            return Err(DropError::Full);
        }
        self.state.next_id += 1;
        let item = InboxItem {
            id: self.state.next_id,
            box_id: id.to_owned(),
            kind: record.kind,
            label: record.label,
            at_ms: now_ms,
            headers,
            body,
        };
        self.state.held.push(Held { owner: record.owner, item });
        self.save();
        Ok(self.state.next_id)
    }

    /// What `owner`'s boxes (of `kind`, or all) hold, oldest first.
    pub fn inbox(&mut self, owner: &str, kind: Option<BoxKind>, now_ms: u64) -> Vec<InboxItem> {
        if self.expire(now_ms) {
            self.save();
        }
        self.state
            .held
            .iter()
            .filter(|h| h.owner == owner && kind.is_none_or(|k| h.item.kind == k))
            .map(|h| h.item.clone())
            .collect()
    }

    /// Forgets delivered items (only the owner's).
    pub fn ack(&mut self, owner: &str, ids: &[u64]) -> usize {
        let before = self.state.held.len();
        self.state.held.retain(|h| h.owner != owner || !ids.contains(&h.item.id));
        let removed = before - self.state.held.len();
        if removed > 0 {
            self.save();
        }
        removed
    }

    /// Claims a guest link id for `owner`; `false` when another host has it.
    pub fn claim_tunnel(&mut self, id: &str, owner: &str) -> bool {
        match self.state.tunnels.get(id) {
            Some(existing) => existing == owner,
            None => {
                self.state.tunnels.insert(id.to_owned(), owner.to_owned());
                self.save();
                true
            }
        }
    }

    fn expire(&mut self, now_ms: u64) -> bool {
        let before = self.state.held.len();
        let hold = self.hold_ms;
        self.state.held.retain(|h| now_ms.saturating_sub(h.item.at_ms) < hold);
        self.state.held.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(kind: BoxKind) -> BoxSpec {
        BoxSpec { kind, label: "l".into() }
    }

    #[test]
    fn boxes_belong_to_one_host() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 10, 1_000).unwrap();
        assert!(store.open_box("b1", "host-a", spec(BoxKind::Webhook), 0));
        assert!(!store.open_box("b1", "host-b", spec(BoxKind::Webhook), 0));
        assert!(store.open_box("b1", "host-a", spec(BoxKind::Device), 0));
        assert_eq!(store.drop_into("nope", vec![], "x".into(), 1), Err(DropError::Unknown));
        let id = store.drop_into("b1", vec![("content-type".into(), "a/b".into())], "eA".into(), 1).unwrap();
        assert!(store.inbox("host-b", None, 2).is_empty());
        assert!(store.inbox("host-a", Some(BoxKind::Webhook), 2).is_empty());
        let items = store.inbox("host-a", Some(BoxKind::Device), 2);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, BoxKind::Device);
        assert_eq!(store.ack("host-b", &[id]), 0);
        assert_eq!(store.ack("host-a", &[id]), 1);
        assert!(store.inbox("host-a", None, 3).is_empty());
        assert!(!store.close_box("b1", "host-b"));
        assert!(store.close_box("b1", "host-a"));
    }

    #[test]
    fn holds_survive_a_restart_then_expire() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut store = Store::open(dir.path(), 2, 1_000).unwrap();
            store.open_box("b", "h", spec(BoxKind::Webhook), 0);
            store.drop_into("b", vec![], "1".into(), 10).unwrap();
            store.drop_into("b", vec![], "2".into(), 20).unwrap();
            assert_eq!(store.drop_into("b", vec![], "3".into(), 30), Err(DropError::Full));
            assert!(store.claim_tunnel("t", "h"));
        }
        let mut store = Store::open(dir.path(), 2, 1_000).unwrap();
        assert_eq!(store.inbox("h", None, 500).len(), 2);
        assert!(!store.claim_tunnel("t", "other"));
        assert!(store.claim_tunnel("t", "h"));
        // Ids keep increasing after a restart.
        store.ack("h", &[1]);
        assert_eq!(store.drop_into("b", vec![], "4".into(), 600).unwrap(), 3);
        // Held longer than a second: gone.
        assert_eq!(store.inbox("h", None, 1_025).iter().map(|i| i.id).collect::<Vec<_>>(), vec![3]);
    }

    #[test]
    fn a_damaged_file_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{nope").unwrap();
        let mut store = Store::open(dir.path(), 2, 1_000).unwrap();
        assert!(store.inbox("h", None, 0).is_empty());
    }
}
