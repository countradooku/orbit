//! Writing a text file the user asked for into a workspace (a plan saved
//! as Markdown): never outside the root, never over a file unless asked.

use std::path::{Component, Path};

use super::fs::canonical;

/// The longest text saved this way.
pub(crate) const MAX_SAVE_BYTES: usize = 4 * 1024 * 1024;

/// Writes `contents` to `relative` under `root`, making its folders. Refused
/// when the path leaves the root (`..`, an absolute path, a symlinked
/// folder pointing out), names a folder, or names an existing file and
/// `overwrite` is off. Returns the absolute path written.
pub(crate) fn write_text(root: &Path, relative: &str, contents: &str, overwrite: bool) -> Result<String, String> {
    let relative = relative.trim();
    if relative.is_empty() || relative.contains('\0') || relative.ends_with(['/', '\\']) {
        return Err("Give the file a name.".into());
    }
    if contents.len() > MAX_SAVE_BYTES {
        return Err("That is too long to save.".into());
    }
    let rel = Path::new(relative);
    if rel.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(format!("“{relative}” is outside the workspace."));
    }
    let root = canonical(root).map_err(|e| format!("Couldn’t open the workspace {}: {e}", root.display()))?;
    let path = root.join(rel);
    let parent = path.parent().unwrap_or(&root).to_owned();
    std::fs::create_dir_all(&parent).map_err(|e| format!("Couldn’t make the folder for “{relative}”: {e}"))?;
    let parent = canonical(&parent).map_err(|e| format!("Couldn’t open the folder for “{relative}”: {e}"))?;
    if !parent.starts_with(&root) {
        return Err(format!("“{relative}” is outside the workspace."));
    }
    let path = parent.join(path.file_name().ok_or("Give the file a name.")?);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => return Err(format!("“{relative}” is a folder.")),
        Ok(_) if !overwrite => return Err(format!("“{relative}” already exists.")),
        _ => {}
    }
    let tmp = path.with_extension("orbit-save.tmp");
    std::fs::write(&tmp, contents)
        .and_then(|_| std::fs::rename(&tmp, &path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Couldn’t save “{relative}”: {e}")
        })?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::write_text;

    #[test]
    fn a_file_is_written_under_the_root_and_never_outside_or_over_another() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let written = write_text(root, "plans/fix-the-parser.md", "# Fix the parser\n", false).unwrap();
        assert!(written.ends_with("fix-the-parser.md"), "{written}");
        assert_eq!(std::fs::read_to_string(root.join("plans/fix-the-parser.md")).unwrap(), "# Fix the parser\n");
        // Not over an existing file unless asked.
        let err = write_text(root, "plans/fix-the-parser.md", "again", false).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        write_text(root, "plans/fix-the-parser.md", "again", true).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("plans/fix-the-parser.md")).unwrap(), "again");
        // Never outside the workspace, nor onto a folder.
        for bad in ["../escape.md", "/etc/escape.md", "", "plans/"] {
            assert!(write_text(root, bad, "x", true).is_err(), "{bad}");
        }
        assert!(write_text(root, "plans", "x", true).unwrap_err().contains("folder"));
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("link")).unwrap();
            assert!(write_text(root, "link/escape.md", "x", true).unwrap_err().contains("outside"));
        }
    }
}
