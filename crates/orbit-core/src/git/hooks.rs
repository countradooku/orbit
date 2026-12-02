//! Repository hooks and Orbit's own git commands.
//!
//! Git runs a repository's hooks for anyone who commits or pushes there, so
//! a cloned repository could run its own code the moment Orbit's Commit or
//! Push button is pressed. Orbit's git commands therefore run with
//! `core.hooksPath` pointed at an empty folder: no hook runs. A push is the
//! exception users rely on (a `pre-push` that runs the tests): when the
//! repository has one, Orbit pushes only once a person approved the hook's
//! exact contents (its BLAKE3 digest), and then runs it.

use std::path::{Path, PathBuf};

use super::cmd::Opts;
use super::{Git, GitError, Result};

/// The hooks a push runs.
pub const PUSH_HOOKS: [&str; 1] = ["pre-push"];

/// The largest hook shown for review.
const MAX_SHOWN: usize = 64 * 1024;

/// A hook a repository has, as the approval dialog shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookFile {
    pub name: String,
    pub path: PathBuf,
    /// The contents (the start of a very large hook).
    pub contents: String,
    pub digest: String,
}

/// The repository's shared git folder (the main checkout's `.git`, also for
/// a linked worktree), canonical: what approvals are kept by. Read from the
/// files, no process.
pub fn common_dir(path: &Path) -> Option<PathBuf> {
    let mut dir = Some(path);
    while let Some(d) = dir {
        let git = d.join(".git");
        if git.is_dir() {
            return std::fs::canonicalize(git).ok();
        }
        if git.is_file() {
            let text = std::fs::read_to_string(&git).ok()?;
            let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:")).map(str::trim)?;
            let gitdir = if Path::new(gitdir).is_absolute() { PathBuf::from(gitdir) } else { d.join(gitdir) };
            let common = match std::fs::read_to_string(gitdir.join("commondir")) {
                Ok(rel) => {
                    let rel = rel.trim();
                    if Path::new(rel).is_absolute() { PathBuf::from(rel) } else { gitdir.join(rel) }
                }
                Err(_) => gitdir,
            };
            return std::fs::canonicalize(common).ok();
        }
        dir = d.parent();
    }
    None
}

fn digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

#[cfg(unix)]
fn runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runnable(path: &Path) -> bool {
    path.is_file()
}

impl Git {
    /// The empty folder Orbit's git commands use as `core.hooksPath`.
    pub(crate) fn no_hooks_dir(&self) -> PathBuf {
        let dir = self.inner.cfg.data_dir.join("no-hooks");
        if !dir.is_dir() {
            let _ = std::fs::create_dir_all(&dir);
        }
        dir
    }

    /// Replaces the approved hooks (from the host's preferences).
    pub fn set_hook_approvals(&self, approvals: Vec<orbit_proto::HookApproval>) {
        *self.inner.hook_approvals.lock().unwrap() = approvals;
    }

    /// The hooks `names` the repository at `repo` would run, with their
    /// contents; hooks that are absent or not executable are left out.
    pub async fn hooks(&self, repo: &Path, names: &[&str]) -> Result<Vec<HookFile>> {
        let mut out = Vec::new();
        for name in names {
            let argv = ["rev-parse", "--git-path", &format!("hooks/{name}")];
            // Read with the repository's own hook settings.
            let path = self.git_output(repo, argv, Opts { hooks: true, ..Opts::default() }).await?;
            if !path.ok() {
                continue;
            }
            let path = PathBuf::from(path.stdout_text());
            let path = if path.is_absolute() { path } else { repo.join(path) };
            if !runnable(&path) {
                continue;
            }
            let bytes = tokio::fs::read(&path).await?;
            let mut contents = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_SHOWN)]).into_owned();
            if bytes.len() > MAX_SHOWN {
                contents.push_str("\n…");
            }
            out.push(HookFile { name: (*name).to_owned(), path, contents, digest: digest(&bytes) });
        }
        Ok(out)
    }

    /// Whether a push from `repo` may run its hooks: `Ok(false)` when it has
    /// none, `Ok(true)` when every one is approved at its current contents,
    /// [`GitError::HookNotApproved`] otherwise.
    pub(crate) async fn push_hooks_allowed(&self, repo: &Path) -> Result<bool> {
        let hooks = self.hooks(repo, &PUSH_HOOKS).await?;
        if hooks.is_empty() {
            return Ok(false);
        }
        let key = common_dir(repo).map(|d| d.display().to_string()).unwrap_or_default();
        let approvals = self.inner.hook_approvals.lock().unwrap().clone();
        for hook in &hooks {
            if !approvals.iter().any(|a| a.repo == key && a.hook == hook.name && a.digest == hook.digest) {
                return Err(GitError::HookNotApproved(hook.name.clone()));
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linked_worktree_shares_its_repositorys_folder() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        std::fs::create_dir_all(main.join(".git/worktrees/wt")).unwrap();
        std::fs::write(main.join(".git/worktrees/wt/commondir"), "../..\n").unwrap();
        let wt = dir.path().join("wt");
        std::fs::create_dir_all(wt.join("src")).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", main.join(".git/worktrees/wt").display())).unwrap();
        let expected = std::fs::canonicalize(main.join(".git")).unwrap();
        assert_eq!(common_dir(&main), Some(expected.clone()));
        assert_eq!(common_dir(&wt.join("src")), Some(expected));
        assert_eq!(common_dir(Path::new("/")), None);
    }
}
