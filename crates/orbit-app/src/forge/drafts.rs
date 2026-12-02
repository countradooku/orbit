//! Line comments drafted in a pull request's Code tab, kept on this
//! computer (`<data>/review-drafts.json`) until the review is submitted or
//! they are discarded, so a restart loses none.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui_kit::*;
use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "review-drafts.json";
const VERSION: u32 = 1;

/// One drafted comment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    pub path: String,
    /// On the removed side of the diff.
    pub old_side: bool,
    pub start: usize,
    pub end: usize,
    pub body: String,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    version: u32,
    /// By pull request address.
    drafts: HashMap<String, Vec<Stored>>,
}

#[derive(Default)]
struct Store {
    path: Option<PathBuf>,
    drafts: HashMap<String, Vec<Stored>>,
}

impl Global for Store {}

/// Reads the drafts; a missing, newer or unreadable file holds none.
pub fn init(data_dir: &Path, cx: &mut App) {
    let path = data_dir.join(FILE_NAME);
    let drafts = std::fs::read_to_string(&path).map(|t| parse(&t)).unwrap_or_default();
    cx.set_global(Store { path: Some(path), drafts });
}

fn parse(text: &str) -> HashMap<String, Vec<Stored>> {
    match sonic_rs::from_str::<File>(text) {
        Ok(file) if file.version == VERSION => file.drafts,
        _ => HashMap::new(),
    }
}

/// The drafts kept for a pull request.
pub fn get(pr: &str, cx: &App) -> Vec<Stored> {
    cx.try_global::<Store>().and_then(|s| s.drafts.get(pr).cloned()).unwrap_or_default()
}

/// Keeps `drafts` for a pull request (none forgets it) and saves when they
/// changed.
pub fn set(pr: &str, drafts: Vec<Stored>, cx: &mut App) {
    let store = cx.default_global::<Store>();
    let before = store.drafts.get(pr).cloned().unwrap_or_default();
    if before == drafts {
        return;
    }
    if drafts.is_empty() {
        store.drafts.remove(pr);
    } else {
        store.drafts.insert(pr.to_owned(), drafts);
    }
    let Some(path) = store.path.clone() else { return };
    let text = sonic_rs::to_string(&File { version: VERSION, drafts: store.drafts.clone() }).unwrap_or_default();
    cx.background_spawn(async move {
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)) {
            log::warn!("couldn’t save {}: {e}", path.display());
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{File, Stored, VERSION, parse};

    #[test]
    fn drafts_read_back_and_other_versions_hold_none() {
        let mut drafts = HashMap::new();
        drafts.insert("https://github.com/a/b/pull/1".to_owned(), vec![Stored { path: "a.rs".into(), old_side: false, start: 3, end: 4, body: "Why?".into() }]);
        let text = sonic_rs::to_string(&File { version: VERSION, drafts: drafts.clone() }).unwrap();
        assert_eq!(parse(&text), drafts);
        assert!(parse(r#"{"version":9,"drafts":{}}"#).is_empty());
        assert!(parse("nonsense").is_empty());
    }
}
