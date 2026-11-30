//! Orbit's data folder is owner-only on Unix (conversation history and
//! attachments live there), whatever the umask and wherever `ORBIT_DATA`
//! points. A test binary of its own, because the umask is process-wide.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use orbit_core::store::Store;
use orbit_core::{EngineHandle, EngineOptions};

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap_or_else(|err| panic!("{}: {err}", path.display())).permissions().mode() & 0o777
}

#[test]
fn a_fresh_data_folder_is_owner_only_under_a_022_umask() {
    // SAFETY: `umask` only swaps the process's file creation mask.
    let previous = unsafe { libc::umask(0o022) };

    // A shared, traversable parent, as `ORBIT_DATA=/srv/shared/orbit` would have.
    let root = tempfile::tempdir().unwrap();
    let shared = root.path().join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
    let data = shared.join("orbit").join("data");

    // The normal startup path: the engine opens (and creates) the store.
    let engine = EngineHandle::start(EngineOptions { data_dir: data.clone(), probe_providers: false }).unwrap();
    engine.shutdown();

    assert_eq!(mode(&data), 0o700, "the data folder");
    for dir in ["threads", "blobs"] {
        assert_eq!(mode(&data.join(dir)), 0o700, "{dir}/");
    }
    for file in ["meta.log", "lock"] {
        assert_eq!(mode(&data.join(file)), 0o600, "{file}");
    }

    // Attachments, as the engine stores them.
    let attachment = Store::put_blob_in(&data, "notes.txt".into(), "text/plain".into(), b"private").unwrap();
    let blob = data.join("blobs").join(&attachment.hash[..2]).join(&attachment.hash);
    assert_eq!(mode(&blob), 0o600, "an attachment blob");
    assert_eq!(mode(blob.parent().unwrap()), 0o700, "a blob shard folder");

    // SAFETY: as above.
    unsafe { libc::umask(previous) };
}
