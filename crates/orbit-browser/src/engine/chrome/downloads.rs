//! Downloads from Chrome pages, delivered to the Downloads folder without
//! ever replacing a file there.
//!
//! Headless Chrome told to save downloads in a folder writes each one under
//! the name the site suggests, over any file of that name. So it saves them
//! under their download ids in a staging folder in its own profile
//! (`allowAndName`), and Orbit moves each finished one to the Downloads
//! folder under a name nothing has: `report.pdf`, else `report (1).pdf`, and
//! so on, claimed atomically. The notice names the file as saved.

use std::io;
use std::path::{Path, PathBuf};

/// Where Chrome writes downloads while they run, in its profile.
pub(crate) fn staging_dir(profile: &Path) -> PathBuf {
    profile.join("Orbit downloads")
}

/// The file name a site suggested, as one plain name: no folders, nothing
/// hidden, never empty.
fn plain_name(suggested: &str) -> String {
    let name = Path::new(suggested).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name = name.trim().trim_start_matches('.').to_owned();
    if name.is_empty() { "download".to_owned() } else { name }
}

/// The `n`th name to try for `name`: itself, then `stem (n).ext`.
fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

/// Moves the finished download `staged` into `dir` under the first name
/// from `suggested` that no file there has, and returns where it went. A
/// file already there is never touched.
pub(crate) fn deliver(staged: &Path, dir: &Path, suggested: &str) -> io::Result<PathBuf> {
    let name = plain_name(suggested);
    for n in 0..10_000 {
        let target = dir.join(numbered(&name, n));
        // A hard link fails when the name is taken: claimed atomically.
        match std::fs::hard_link(staged, &target) {
            Ok(()) => {
                std::fs::remove_file(staged)?;
                return Ok(target);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => {}
        }
        // Another file system, or links not allowed: a copy into a file
        // made for it.
        let mut out = match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let copied = std::fs::File::open(staged).and_then(|mut source| io::copy(&mut source, &mut out));
        if let Err(e) = copied {
            drop(out);
            let _ = std::fs::remove_file(&target);
            return Err(e);
        }
        std::fs::remove_file(staged)?;
        return Ok(target);
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "every name for the file is taken"))
}

/// The notice's sentence for a download saved at `path` that the site
/// called `suggested`.
pub(crate) fn notice(path: &Path, downloads: &Path, suggested: &str) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = if path.parent() == Some(downloads) {
        "your Downloads folder".to_owned()
    } else {
        path.parent().map(|p| p.display().to_string()).unwrap_or_default()
    };
    if name == plain_name(suggested) {
        format!("Saved “{name}” to {folder}.")
    } else {
        format!("Saved as “{name}” to {folder}: a file named “{}” was already there.", plain_name(suggested))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_and_numbered_before_the_extension() {
        assert_eq!(plain_name("report.pdf"), "report.pdf");
        assert_eq!(plain_name("../../.bashrc"), "bashrc", "no folders, nothing hidden");
        assert_eq!(plain_name(""), "download");
        assert_eq!(numbered("report.pdf", 0), "report.pdf");
        assert_eq!(numbered("report.pdf", 2), "report (2).pdf");
        assert_eq!(numbered("README", 1), "README (1)");
    }

    #[test]
    fn a_download_never_replaces_a_file_and_says_what_it_is_called() {
        let dir = tempfile::tempdir().unwrap();
        let (staging, downloads) = (dir.path().join("staging"), dir.path().join("Downloads"));
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::write(downloads.join("notes.txt"), "mine").unwrap();
        std::fs::write(downloads.join("notes (1).txt"), "mine too").unwrap();
        let staged = staging.join("2f5e-guid");
        std::fs::write(&staged, "from the page").unwrap();
        let saved = deliver(&staged, &downloads, "notes.txt").unwrap();
        assert_eq!(saved, downloads.join("notes (2).txt"));
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "from the page");
        assert_eq!(std::fs::read_to_string(downloads.join("notes.txt")).unwrap(), "mine", "untouched");
        assert!(!staged.exists(), "moved, not copied");
        assert_eq!(
            notice(&saved, &downloads, "notes.txt"),
            "Saved as “notes (2).txt” to your Downloads folder: a file named “notes.txt” was already there."
        );
        std::fs::write(&staged, "again").unwrap();
        let fresh = deliver(&staged, &downloads, "new.txt").unwrap();
        assert_eq!(notice(&fresh, &downloads, "new.txt"), "Saved “new.txt” to your Downloads folder.");
    }
}
