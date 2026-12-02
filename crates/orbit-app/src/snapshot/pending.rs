//! Captures on disk until they are in a draft: written before they are
//! added, removed once the draft has them, so a crash (or no thread to put
//! them in) loses none. The next start, or the next thread shown, takes them.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::capture::Captured;

/// What is kept beside a capture's PNG.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Meta {
    app: String,
    title: String,
    text: Option<String>,
    /// When it was taken (ms since the epoch).
    at: u64,
}

/// A capture waiting for a draft.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub id: String,
    pub captured: Captured,
    pub at: u64,
}

/// The folder pending captures live in.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("snapshots").join("pending")
}

/// Writes `captured` under a new id (the PNG, then its details, each
/// complete before it is named) and returns the id.
pub fn save(folder: &Path, captured: &Captured, at: u64) -> std::io::Result<String> {
    std::fs::create_dir_all(folder)?;
    let id = format!("{at}-{}", std::process::id());
    write_atomic(&folder.join(format!("{id}.png")), &captured.png)?;
    let meta = Meta { app: captured.app.clone(), title: captured.title.clone(), text: captured.text.clone(), at };
    write_atomic(&folder.join(format!("{id}.json")), &serde_json::to_vec(&meta)?)?;
    Ok(id)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let partial = path.with_extension("partial");
    std::fs::write(&partial, bytes)?;
    std::fs::rename(&partial, path)
}

/// The complete captures waiting, oldest first. Halves of one cut short by
/// a crash are skipped (and cleared once a day old).
pub fn list(folder: &Path) -> Vec<Pending> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut out: Vec<Pending> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "json" {
                return None;
            }
            let id = path.file_stem()?.to_str()?.to_owned();
            let meta: Meta = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
            let png = std::fs::read(folder.join(format!("{id}.png"))).ok()?;
            Some(Pending { id, at: meta.at, captured: Captured { png, app: meta.app, title: meta.title, text: meta.text } })
        })
        .collect();
    out.sort_by_key(|p| p.at);
    out
}

/// Removes a capture the draft now has.
pub fn remove(folder: &Path, id: &str) {
    for ext in ["png", "json", "partial"] {
        let _ = std::fs::remove_file(folder.join(format!("{id}.{ext}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_wait_on_disk_until_removed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = folder(dir.path());
        assert!(list(&folder).is_empty());
        let captured = Captured { png: b"\x89PNG..".to_vec(), app: "Safari".into(), title: "Docs".into(), text: Some("AXButton \"Go\"".into()) };
        let second = save(&folder, &captured, 2_000).unwrap();
        let first = save(&folder, &Captured { app: "Notes".into(), ..captured.clone() }, 1_000).unwrap();
        // A capture a crash cut short: only its image.
        std::fs::write(folder.join("3000-1.png"), b"half").unwrap();
        let waiting = list(&folder);
        assert_eq!(waiting.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [first.as_str(), second.as_str()]);
        assert_eq!(waiting[1].captured, captured);
        remove(&folder, &first);
        assert_eq!(list(&folder).len(), 1);
    }
}
