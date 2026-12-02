//! Model files already on this computer: a copy in the Hugging Face cache
//! (`~/.cache/huggingface/hub`, where other tools that use the same
//! published files keep them), or a file the user points at. Either is
//! installed through the store like a download ([`LocalFetch`]), so it is
//! checked against the catalog's SHA-256 before it is used; whatever is
//! missing (usually the small tokenizer) is still downloaded.
//!
//! Handy and other whisper.cpp apps keep `ggml-*.bin` files, a format this
//! engine doesn't load; they are not offered.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::catalog::{MODELS, ModelFile, ModelInfo};
use crate::store::{Chunk, Fetch, FileFetch};

/// Where Hugging Face's cache may be: `$HF_HUB_CACHE`, `$HF_HOME/hub`,
/// `~/.cache/huggingface/hub`.
pub fn hf_cache_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = std::env::var_os("HF_HUB_CACHE") {
        out.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("HF_HOME") {
        out.push(PathBuf::from(dir).join("hub"));
    }
    if let Some(home) = std::env::home_dir() {
        out.push(home.join(".cache").join("huggingface").join("hub"));
    }
    out.dedup();
    out
}

/// `(repository, revision, file name)` of a Hugging Face `resolve` URL.
fn hf_parts(url: &str) -> Option<(&str, &str, &str)> {
    let rest = url.strip_prefix("https://huggingface.co/")?;
    let (repo, rest) = rest.split_once("/resolve/")?;
    let (revision, file) = rest.split_once('/')?;
    Some((repo, revision, file))
}

/// `file`'s copy in a Hugging Face cache under `roots`: the revision the
/// catalog names, else any snapshot with a file of the right size.
pub fn hf_cached(file: &ModelFile, roots: &[PathBuf]) -> Option<PathBuf> {
    let (repo, revision, name) = hf_parts(file.url)?;
    let folder = format!("models--{}", repo.replace('/', "--"));
    let sized = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == file.size);
    for root in roots {
        let snapshots = root.join(&folder).join("snapshots");
        let exact = snapshots.join(revision).join(name);
        if sized(&exact) {
            return Some(exact);
        }
        let Ok(entries) = std::fs::read_dir(&snapshots) else { continue };
        for entry in entries.flatten() {
            let candidate = entry.path().join(name);
            if sized(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// The local copies of `model`'s files found in the cache, by URL; empty
/// when its weights aren't there (a tokenizer alone saves little).
pub fn cached(model: &ModelInfo, roots: &[PathBuf]) -> HashMap<&'static str, PathBuf> {
    let mut out = HashMap::new();
    let Some(weights) = hf_cached(model.weights.file(), roots) else { return out };
    out.insert(model.weights.file().url, weights);
    if let Some(tokenizer) = hf_cached(&model.tokenizer, roots) {
        out.insert(model.tokenizer.url, tokenizer);
    }
    out
}

/// Which catalog file `path` is, by its size and then its SHA-256 (read
/// once, off the UI thread): the models it belongs to and the file's URL.
pub fn identify(path: &Path) -> Option<(Vec<&'static ModelInfo>, &'static str)> {
    let size = std::fs::metadata(path).ok()?.len();
    let candidates: Vec<(&'static ModelInfo, &'static ModelFile)> = MODELS
        .iter()
        .flat_map(|m| [(m, m.weights.file()), (m, &m.tokenizer)])
        .filter(|(_, f)| f.size == size)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let digest = sha256_file(path).ok()?;
    let matching: Vec<(&'static ModelInfo, &'static ModelFile)> =
        candidates.into_iter().filter(|(_, f)| f.sha256 == digest).collect();
    let url = matching.first()?.1.url;
    Some((matching.into_iter().map(|(m, _)| m).collect(), url))
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::Digest as _;
    let mut file = File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Serves the URLs it has a local file for from that file, the rest from
/// `fallback` (the network).
pub struct LocalFetch {
    pub files: HashMap<&'static str, PathBuf>,
    pub fallback: Arc<dyn Fetch>,
}

impl Fetch for LocalFetch {
    fn fetch(&self, url: &str, offset: u64, sink: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>) -> Result<(), String> {
        match self.files.get(url) {
            Some(path) => FileFetch.fetch(&path.display().to_string(), offset, sink),
            None => self.fallback.fetch(url, offset, sink),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hugging_face_urls_name_their_cache_folder() {
        let url = "https://huggingface.co/lmz/candle-whisper/resolve/02d8350e/model-tiny-en-q80.gguf";
        assert_eq!(hf_parts(url), Some(("lmz/candle-whisper", "02d8350e", "model-tiny-en-q80.gguf")));
        assert_eq!(hf_parts("https://example.com/x"), None);
    }

    #[test]
    fn a_cached_copy_is_found_by_revision_or_size() {
        let root = tempfile::tempdir().unwrap();
        let file = ModelFile { url: "https://huggingface.co/o/r/resolve/abc/m.gguf", size: 5, sha256: "" };
        assert_eq!(hf_cached(&file, &[root.path().to_owned()]), None);
        let other = root.path().join("models--o--r/snapshots/zzz");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("m.gguf"), b"12345").unwrap();
        assert_eq!(hf_cached(&file, &[root.path().to_owned()]), Some(other.join("m.gguf")), "another snapshot, right size");
        std::fs::write(other.join("m.gguf"), b"1234").unwrap();
        assert_eq!(hf_cached(&file, &[root.path().to_owned()]), None, "the wrong size isn't it");
    }

    #[test]
    fn local_files_are_served_and_the_rest_fetched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("weights");
        std::fs::write(&path, b"hello world").unwrap();
        struct Net;
        impl Fetch for Net {
            fn fetch(&self, _: &str, _: u64, sink: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>) -> Result<(), String> {
                sink(Chunk::Data(b"net"))
            }
        }
        let fetch = LocalFetch { files: HashMap::from([("https://x/a", path)]), fallback: Arc::new(Net) };
        let read = |url: &str, offset: u64| {
            let mut got = Vec::new();
            fetch
                .fetch(url, offset, &mut |c| {
                    if let Chunk::Data(d) = c {
                        got.extend_from_slice(d);
                    }
                    Ok(())
                })
                .unwrap();
            got
        };
        assert_eq!(read("https://x/a", 6), b"world", "from the offset");
        assert_eq!(read("https://x/b", 0), b"net");
        assert_eq!(identify(dir.path().join("weights").as_path()), None, "not a catalog file");
    }
}
