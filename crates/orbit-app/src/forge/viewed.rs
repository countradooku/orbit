//! Files marked viewed in a pull request's Code tab, kept on this computer
//! in `<data folder>/viewed.json` (written atomically, off the UI thread).
//!
//! A mark belongs to a pull request (its address), its head commit and a
//! file's path, with a fingerprint of the file's change. When new commits
//! arrive, a file whose change reads the same keeps its mark; any other
//! starts unviewed again, as on GitHub. Marks older than 30 days are dropped
//! when the file is read.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::*;
use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "viewed.json";
const VERSION: u32 = 1;
/// Marks older than this are forgotten.
const KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// One file marked viewed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Mark {
    /// The pull request's address.
    pr: String,
    head: String,
    path: String,
    /// [`fingerprints`] of the file's change when it was marked; empty when
    /// it couldn't be read, which matches no other head.
    change: String,
    at_ms: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    version: u32,
    marks: Vec<Mark>,
}

/// Every mark on this computer.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Marks {
    marks: Vec<Mark>,
}

impl Marks {
    /// The marks in `text`, without those older than 30 days at `now`. A
    /// file from a newer Orbit, or one that can't be read, holds none.
    pub(crate) fn parse(text: &str, now: u64) -> Self {
        let Ok(stored) = sonic_rs::from_str::<Stored>(text) else { return Self::default() };
        if stored.version != VERSION {
            return Self::default();
        }
        let marks = stored.marks.into_iter().filter(|m| now.saturating_sub(m.at_ms) <= KEEP_MS).collect();
        Self { marks }
    }

    pub(crate) fn to_json(&self) -> String {
        let stored = Stored { version: VERSION, marks: self.marks.clone() };
        sonic_rs::to_string(&stored).unwrap_or_default()
    }

    /// The paths marked viewed on `pr` at `head`.
    pub(crate) fn on_head(&self, pr: &str, head: &str) -> HashSet<String> {
        self.marks.iter().filter(|m| m.pr == pr && m.head == head).map(|m| m.path.clone()).collect()
    }

    /// The paths viewed on `pr` at `head`, given each file's change there:
    /// those marked on this head, and those marked on an earlier head whose
    /// change reads the same. Marks carried over are recorded on `head` and
    /// the pull request's other heads are forgotten, so the file keeps one
    /// set per pull request. Returns whether anything changed.
    pub(crate) fn adopt(&mut self, pr: &str, head: &str, changes: &HashMap<String, String>, now: u64) -> (HashSet<String>, bool) {
        let mut viewed = self.on_head(pr, head);
        let carried: Vec<Mark> = self
            .marks
            .iter()
            .filter(|m| m.pr == pr && m.head != head && !viewed.contains(&m.path))
            .filter(|m| !m.change.is_empty() && changes.get(&m.path) == Some(&m.change))
            .map(|m| Mark { head: head.to_owned(), at_ms: now, ..m.clone() })
            .collect();
        let before = self.marks.len();
        let others = self.marks.iter().any(|m| m.pr == pr && m.head != head);
        self.marks.retain(|m| m.pr != pr || m.head == head);
        let mut seen = HashSet::new();
        for mark in carried {
            if seen.insert(mark.path.clone()) {
                viewed.insert(mark.path.clone());
                self.marks.push(mark);
            }
        }
        (viewed, others || self.marks.len() != before)
    }

    /// Marks `path` viewed or not; returns whether anything changed.
    pub(crate) fn set(&mut self, pr: &str, head: &str, path: &str, change: &str, viewed: bool, now: u64) -> bool {
        let before = self.marks.len();
        self.marks.retain(|m| !(m.pr == pr && m.head == head && m.path == path));
        if viewed {
            self.marks.push(Mark { pr: pr.into(), head: head.into(), path: path.into(), change: change.into(), at_ms: now });
            return true;
        }
        self.marks.len() != before
    }
}

/// A fingerprint of each file's change in a unified diff, in the order its
/// files appear: the file's headers and hunks, without the `index` line
/// (blob ids change when only the base moved). FNV-1a, so a fingerprint
/// stays the same across versions of Orbit.
pub(crate) fn fingerprints(patch: &str) -> Vec<String> {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut out = Vec::new();
    let mut hash: Option<u64> = None;
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            if let Some(h) = hash.take() {
                out.push(format!("{h:016x}"));
            }
            hash = Some(OFFSET);
        }
        let Some(h) = hash.as_mut() else { continue };
        if line.starts_with("index ") {
            continue;
        }
        for byte in line.bytes().chain(std::iter::once(b'\n')) {
            *h ^= u64::from(byte);
            *h = h.wrapping_mul(PRIME);
        }
    }
    if let Some(h) = hash {
        out.push(format!("{h:016x}"));
    }
    out
}

/// The marks of this computer, and where they are kept (`None`: nowhere,
/// before [`init`] and in tests).
#[derive(Default)]
struct Store {
    path: Option<PathBuf>,
    marks: Marks,
    /// Saves asked for so far, numbering each.
    saves: u64,
}

impl Global for Store {}

/// Reads the marks; a missing or unreadable file holds none.
pub fn init(data_dir: &Path, cx: &mut App) {
    let path = data_dir.join(FILE_NAME);
    let marks = std::fs::read_to_string(&path).map(|text| Marks::parse(&text, now_ms())).unwrap_or_default();
    cx.set_global(Store { path: Some(path), marks, saves: 0 });
}

fn now_ms() -> u64 {
    orbit_proto::now_ms()
}

/// The paths viewed on `pr` at `head` before its diff is read: those
/// marked on this very head.
pub fn on_head(pr: &str, head: &str, cx: &App) -> HashSet<String> {
    cx.try_global::<Store>().map(|s| s.marks.on_head(pr, head)).unwrap_or_default()
}

/// The paths viewed on `pr` at `head` once its files' changes are known;
/// see [`Marks::adopt`].
pub fn adopt(pr: &str, head: &str, changes: &HashMap<String, String>, cx: &mut App) -> HashSet<String> {
    let store = cx.default_global::<Store>();
    let (viewed, changed) = store.marks.adopt(pr, head, changes, now_ms());
    if changed {
        save(cx);
    }
    viewed
}

/// Marks `path` viewed or not, and saves.
pub fn set(pr: &str, head: &str, path: &str, change: &str, viewed: bool, cx: &mut App) {
    let store = cx.default_global::<Store>();
    if store.marks.set(pr, head, path, change, viewed, now_ms()) {
        save(cx);
    }
}

/// The newest save written so far. Saves run on the background pool, so
/// two quick marks could otherwise write the same temporary file at once,
/// or an older set land after a newer one.
static WRITTEN: std::sync::Mutex<u64> = std::sync::Mutex::new(0);

fn save(cx: &mut App) {
    if !cx.has_global::<Store>() {
        return;
    }
    let store = cx.global_mut::<Store>();
    let Some(path) = store.path.clone() else { return };
    store.saves += 1;
    let (text, save) = (store.marks.to_json(), store.saves);
    cx.background_spawn(async move {
        let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        if *written > save {
            return;
        }
        match write(&path, &text) {
            Ok(()) => *written = save,
            Err(err) => log::warn!("couldn’t save {}: {err}", path.display()),
        }
    })
    .detach();
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{KEEP_MS, Marks, fingerprints};

    const PR: &str = "https://github.com/acme/web/pull/7";
    const DAY: u64 = 24 * 60 * 60 * 1000;

    fn changes(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(p, c)| ((*p).to_owned(), (*c).to_owned())).collect()
    }

    #[test]
    fn marks_survive_a_restart_and_old_ones_are_dropped() {
        let mut marks = Marks::default();
        assert!(marks.set(PR, "aaa", "src/a.rs", "f1", true, 1_000));
        assert!(marks.set(PR, "aaa", "src/b.rs", "f2", true, 40 * DAY));
        let read = Marks::parse(&marks.to_json(), 40 * DAY);
        assert_eq!(read.on_head(PR, "aaa"), ["src/b.rs".to_owned()].into(), "a.rs was marked over 30 days ago");
        assert_eq!(Marks::parse(&marks.to_json(), 40 * DAY + KEEP_MS + 1), Marks::default());
        assert_eq!(Marks::parse("not json", 0), Marks::default());
        assert_eq!(Marks::parse(r#"{"version":99,"marks":[]}"#, 0), Marks::default());
        // Unmarking forgets it.
        let mut read = read;
        assert!(read.set(PR, "aaa", "src/b.rs", "f2", false, 40 * DAY));
        assert!(!read.set(PR, "aaa", "src/b.rs", "f2", false, 40 * DAY), "nothing left to change");
        assert!(read.on_head(PR, "aaa").is_empty());
    }

    #[test]
    fn a_new_head_keeps_the_marks_of_files_whose_change_is_the_same() {
        let mut marks = Marks::default();
        marks.set(PR, "aaa", "same.rs", "f1", true, 0);
        marks.set(PR, "aaa", "edited.rs", "f2", true, 0);
        marks.set("https://github.com/acme/web/pull/8", "aaa", "same.rs", "f1", true, 0);
        let (viewed, changed) = marks.adopt(PR, "bbb", &changes(&[("same.rs", "f1"), ("edited.rs", "f9")]), 5);
        assert!(changed);
        assert_eq!(viewed, ["same.rs".to_owned()].into(), "edited.rs changed, so it is unviewed again");
        // Recorded on the new head; the old head's set is gone.
        assert_eq!(marks.on_head(PR, "bbb"), ["same.rs".to_owned()].into());
        assert!(marks.on_head(PR, "aaa").is_empty());
        assert_eq!(marks.on_head("https://github.com/acme/web/pull/8", "aaa").len(), 1, "another pull request is untouched");
        // Opening the same head again changes nothing.
        let (again, changed) = marks.adopt(PR, "bbb", &changes(&[("same.rs", "f1")]), 6);
        assert_eq!((again, changed), (["same.rs".to_owned()].into(), false));
        // A mark made without a fingerprint never carries over.
        marks.set(PR, "bbb", "unknown.rs", "", true, 7);
        let (viewed, _) = marks.adopt(PR, "ccc", &changes(&[("same.rs", "f1"), ("unknown.rs", "")]), 8);
        assert_eq!(viewed, ["same.rs".to_owned()].into());
    }

    #[test]
    fn fingerprints_follow_the_change_not_the_blob_ids() {
        let patch = |index: &str, line: &str| {
            format!(
                "diff --git a/a.rs b/a.rs\nindex {index} 100644\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old\n+{line}\n\
                 diff --git a/b.rs b/b.rs\nindex 111..222 100644\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-x\n+y\n"
            )
        };
        let first = fingerprints(&patch("abc..def", "new"));
        assert_eq!(first.len(), 2);
        assert_eq!(first, fingerprints(&patch("123..456", "new")), "only the blob ids moved");
        let edited = fingerprints(&patch("abc..fed", "newer"));
        assert_ne!(first[0], edited[0]);
        assert_eq!(first[1], edited[1]);
        assert!(fingerprints("").is_empty());
    }
}
