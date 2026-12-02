//! Completing a typed folder path ([`WorkspaceCommand::CompletePath`]), so
//! Add project by path works the same on this computer and on another
//! host: the host lists its own folders.

use std::path::{Path, PathBuf};

use orbit_proto::*;

/// Suggestions one completion returns at most.
const MAX_SUGGESTIONS: usize = 100;

/// Whether `c` separates folders in a typed path here.
fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// The typed path as a full one: `~` is `home`, a relative path is read
/// from `base`.
fn expand(input: &str, base: &Path, home: Option<&Path>) -> PathBuf {
    if let Some(home) = home {
        if input == "~" {
            return home.to_owned();
        }
        if let Some(rest) = input.strip_prefix('~').filter(|rest| rest.starts_with(is_separator)) {
            let rest = rest.trim_start_matches(is_separator);
            return home.join(rest);
        }
    }
    let path = Path::new(input);
    if path.is_absolute() { path.to_owned() } else { base.join(path) }
}

/// The folders `input` could go on to (see [`WorkspaceCommand::CompletePath`]).
pub(crate) fn complete(input: &str, base: &Path, home: Option<&Path>) -> PathCompletion {
    let typed = input.trim_start();
    // Rebuilt from its parts: no trailing separator, no `.` steps.
    let expanded: PathBuf = expand(typed, base, home).components().collect();
    // "~" and a path ending in a separator list that folder; otherwise the
    // last part is a name being typed.
    let whole_folder = typed.is_empty() || typed == "~" || typed.ends_with(is_separator);
    let (folder, prefix) = if whole_folder {
        (expanded.clone(), String::new())
    } else {
        let name = expanded.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        (expanded.parent().map(Path::to_owned).unwrap_or_else(|| expanded.clone()), name)
    };
    let exact = (!typed.is_empty() && expanded.is_dir()).then(|| expanded.display().to_string());
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return PathCompletion { folder: String::new(), exact, folders: Vec::new() };
    };
    let wanted = prefix.to_lowercase();
    let mut folders: Vec<PathSuggestion> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && !wanted.starts_with('.') {
                return None;
            }
            if !name.to_lowercase().starts_with(&wanted) {
                return None;
            }
            // Follows links: a linked folder is a folder.
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let repo = path.join(".git").exists();
            Some(PathSuggestion { name, path: path.display().to_string(), repo })
        })
        .collect();
    folders.sort_by_cached_key(|f| (f.name.to_lowercase(), f.name.clone()));
    folders.truncate(MAX_SUGGESTIONS);
    PathCompletion { folder: folder.display().to_string(), exact, folders }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(c: &PathCompletion) -> Vec<&str> {
        c.folders.iter().map(|f| f.name.as_str()).collect()
    }

    #[test]
    fn typed_paths_complete_from_their_folder_by_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in ["Code/orbit/.git", "Code/Other", "Code/.hidden", "Docs"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        std::fs::write(root.join("Code/old-notes.txt"), "a file").unwrap();
        let home = root.join("Code");

        // A folder and a trailing separator: everything in it but hidden ones and files.
        let all = complete(&format!("{}/", root.join("Code").display()), root, None);
        assert_eq!(names(&all), vec!["orbit", "Other"]);
        assert!(all.folders[0].repo && !all.folders[1].repo);
        assert_eq!(all.exact.as_deref(), Some(root.join("Code").display().to_string().as_str()));

        // A name being typed, case-insensitively.
        let some = complete(&root.join("Code/o").display().to_string(), root, None);
        assert_eq!(names(&some), vec!["orbit", "Other"]);
        assert_eq!(some.exact, None);
        assert_eq!(names(&complete(&root.join("Code/OR").display().to_string(), root, None)), vec!["orbit"]);

        // Hidden folders when asked for.
        assert_eq!(names(&complete(&root.join("Code/.h").display().to_string(), root, None)), vec![".hidden"]);

        // Relative to the base, and `~` is home.
        assert_eq!(names(&complete("Code/Oth", root, None)), vec!["Other"]);
        assert_eq!(names(&complete("~/orb", root, Some(&home))), vec!["orbit"]);
        assert_eq!(complete("~", root, Some(&home)).folder, home.display().to_string());

        // A folder that isn't there lists nothing.
        let missing = complete(&root.join("Nope/x").display().to_string(), root, None);
        assert!(missing.folders.is_empty() && missing.folder.is_empty());
    }
}
