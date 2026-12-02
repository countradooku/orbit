//! Worktrees for projects that aren't one repository: a folder holding
//! several repositories (each selected one gets its own worktree on the
//! thread's branch, inside a thread folder laid out like the project, with
//! the files outside repositories linked in), and worktrees made by a
//! project's own checked-in command (`[worktree_layout] create`), which
//! Orbit then registers like its own.

use std::path::{Path, PathBuf};

use orbit_proto::{LAYOUT_TIMEOUT_SECONDS, ThreadId};

use super::worktree::{WorktreeExtras, WorktreeInfo, WorktreeRecord};
use super::{Git, GitError, Result};

/// What a checked-in layout command is run with.
pub struct LayoutRun<'a> {
    pub command: &'a str,
    pub project_root: &'a Path,
    pub thread: ThreadId,
    pub branch: &'a str,
    pub base: Option<&'a str>,
    pub repos: &'a [String],
    pub extras: WorktreeExtras,
}

/// Links `from`'s entries into `to`, except `keep` (paths relative to
/// `from`, the selected repositories) and their parents, whose own entries
/// are linked one level down. Links are not followed when the thread folder
/// is removed. Best effort: an entry that can't be linked is left out.
fn link_shared(from: &Path, to: &Path, keep: &[String], prefix: &str) {
    let Ok(entries) = std::fs::read_dir(from) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" || name == ".orbit" {
            continue;
        }
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        if keep.contains(&rel) {
            continue;
        }
        let parent_of_kept = keep.iter().any(|k| k.starts_with(&format!("{rel}/")));
        let target = to.join(&name);
        if parent_of_kept {
            let _ = std::fs::create_dir_all(&target);
            link_shared(&entry.path(), &target, keep, &rel);
            continue;
        }
        if target.exists() {
            continue;
        }
        let source = entry.path();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&source, &target);
        #[cfg(windows)]
        let linked = if source.is_dir() {
            std::os::windows::fs::symlink_dir(&source, &target)
        } else {
            std::os::windows::fs::symlink_file(&source, &target)
        };
        if let Err(e) = linked {
            log::debug!("couldn’t link {} into a thread folder: {e}", source.display());
        }
    }
}

impl Git {
    /// The repository at `repo` has a commit to branch from (its HEAD
    /// resolves), unlike one just made with `git init`.
    pub async fn has_commits(&self, repo: &Path) -> bool {
        self.git_output(repo, ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], Default::default()).await.is_ok_and(|out| out.ok())
    }

    /// Records a worktree made by other means (a multi-repo thread folder, a
    /// layout command) like one of Orbit's own: its ports, and its place in
    /// the registry so it is cleaned up and listed.
    async fn adopt(&self, project_root: &Path, thread: ThreadId, path: &Path, branch: &str, base: &str, extras: &WorktreeExtras) -> Result<WorktreeRecord> {
        let _guard = self.inner.registry.lock().await;
        let mut records = self.load_registry()?;
        records.retain(|r| r.path != path);
        let mut taken = super::worktree::registry_blocks(&records);
        taken.extend(extras.reserved.iter().copied());
        let (port_base, port_count) = super::worktree::allocate_ports(&self.inner.cfg, extras.ports, &taken)?;
        let record = WorktreeRecord {
            thread,
            project_root: project_root.to_owned(),
            path: path.to_owned(),
            branch: branch.to_owned(),
            base: base.to_owned(),
            port_base,
            port_count,
        };
        records.push(record.clone());
        self.save_registry(&records)?;
        Ok(record)
    }

    /// The folder a new thread folder of `project_root` goes in.
    fn thread_folder(&self, project_root: &Path, branch: &str) -> PathBuf {
        let project = project_root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into());
        super::worktree::unused_dir(&self.inner.cfg.worktree_root().join(super::worktree::sanitize(&project)).join(super::worktree::sanitize(branch)))
    }

    /// A thread folder for a project folder holding several repositories:
    /// each of `repos` (relative paths) gets a worktree on `branch` (from
    /// `base` when the repository has that branch, else its own HEAD), and
    /// everything else in the project folder is linked in. Nothing is left
    /// behind when a repository fails. A repository with no commit yet has
    /// nothing to branch from: it is left out, with a note, rather than
    /// failing the others.
    pub async fn create_multi_worktree(
        &self,
        project_root: &Path,
        thread: ThreadId,
        branch: &str,
        base: Option<&str>,
        repos: &[String],
        extras: WorktreeExtras,
    ) -> Result<WorktreeInfo> {
        if repos.is_empty() {
            return Err(GitError::Invalid("Choose at least one repository for the worktree.".into()));
        }
        let mut notes = Vec::new();
        let mut usable = Vec::with_capacity(repos.len());
        for rel in repos {
            if self.has_commits(&project_root.join(rel)).await {
                usable.push(rel.clone());
            } else {
                notes.push(format!("{rel} has no commits yet, so the worktree leaves it out."));
            }
        }
        if usable.is_empty() {
            return Err(GitError::Invalid("None of the chosen repositories has a commit yet to start a worktree from.".into()));
        }
        let repos = usable.as_slice();
        let folder = self.thread_folder(project_root, branch);
        std::fs::create_dir_all(&folder)?;
        let mut made: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
        for rel in repos {
            let main = project_root.join(rel);
            let target = folder.join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let _ = self.git(&main, ["worktree", "prune"]).await;
            let exists = self
                .git_output(&main, ["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")], Default::default())
                .await?
                .ok();
            let has_base = match base {
                Some(b) => self.git_output(&main, ["rev-parse", "--verify", "--quiet", b], Default::default()).await?.ok(),
                None => false,
            };
            let start = if has_base { base.unwrap_or("HEAD") } else { "HEAD" };
            let target_arg = target.display().to_string();
            let added = if exists {
                self.git(&main, ["worktree", "add", target_arg.as_str(), branch]).await
            } else {
                self.git(&main, ["worktree", "add", "-b", branch, target_arg.as_str(), start]).await
            };
            if let Err(e) = added {
                for (main, target, created) in made.iter().rev() {
                    let _ = self.git(main, ["worktree", "remove", "--force", &target.display().to_string()]).await;
                    if *created {
                        let _ = self.git(main, ["branch", "-D", "--", branch]).await;
                    }
                }
                let _ = std::fs::remove_dir_all(&folder);
                return Err(GitError::Invalid(format!("{rel}: {e}")));
            }
            made.push((main, target, !exists));
        }
        for (_, target, _) in &made {
            if let Err(e) = self.update_submodules_in(target, extras.submodules).await {
                notes.push(format!("Submodules in {} didn’t check out ({e}).", target.display()));
            }
        }
        let (from, to, keep) = (project_root.to_owned(), folder.clone(), repos.to_vec());
        let _ = tokio::task::spawn_blocking(move || link_shared(&from, &to, &keep, "")).await;
        let record = self.adopt(project_root, thread, &folder, branch, base.unwrap_or("HEAD"), &extras).await?;
        Ok(WorktreeInfo { record, copied: Vec::new(), setup: None, notes })
    }

    /// Removes a multi-repo thread folder: each repository's worktree (its
    /// branch too, when merged), then the folder with its links. Without
    /// `force`, a repository with uncommitted changes stops it.
    pub(crate) async fn remove_multi_worktree(&self, project_root: &Path, folder: &Path, branch: Option<&str>, force: bool) -> Result<()> {
        let repos = {
            let folder = folder.to_owned();
            tokio::task::spawn_blocking(move || linked_repos(&folder)).await.map_err(|e| GitError::Invalid(e.to_string()))?
        };
        for rel in &repos {
            let main = project_root.join(rel);
            let sub = folder.join(rel).display().to_string();
            let mut argv = vec!["worktree", "remove"];
            if force {
                argv.push("--force");
            }
            argv.push(&sub);
            self.git(&main, &argv).await?;
            if let Some(branch) = branch {
                let _ = self.git(&main, ["branch", "-d", "--", branch]).await;
            }
        }
        if folder.exists() {
            let folder = folder.to_owned();
            tokio::task::spawn_blocking(move || std::fs::remove_dir_all(folder)).await.map_err(|e| GitError::Invalid(e.to_string()))??;
        }
        Ok(())
    }

    /// Runs a project's checked-in layout command to make a thread's
    /// worktree (at most [`LAYOUT_TIMEOUT_SECONDS`]), then registers what it
    /// made. The command gets the folder to fill and where the project goes
    /// in it; it must make that a linked worktree on the thread's branch.
    pub async fn create_layout_worktree(&self, run: LayoutRun<'_>) -> Result<WorktreeInfo> {
        let folder = self.thread_folder(run.project_root, run.branch);
        std::fs::create_dir_all(&folder)?;
        let name = run.project_root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into());
        let project_path = folder.join(&name);
        let vars = layout_env(run.project_root, &folder, &project_path, run.branch, run.base, run.repos);
        let mut env = vars.clone();
        env.extend(run.extras.env.iter().cloned());
        let script = run.command.to_owned();
        let (cwd, mut tail) = (run.project_root.to_owned(), String::new());
        let ran = tokio::time::timeout(
            std::time::Duration::from_secs(LAYOUT_TIMEOUT_SECONDS),
            super::worktree::run_script(&script, &cwd, &env, &mut |_, line: &str| {
                tail.push_str(line);
                tail.push('\n');
            }),
        )
        .await;
        let failed = match ran {
            Err(_) => Some("it ran for more than 10 minutes and was stopped".to_owned()),
            Ok(Err(e)) => Some(e.to_string()),
            Ok(Ok(result)) if result.code != Some(0) => Some(format!("it failed with exit code {}", result.code.unwrap_or(-1))),
            Ok(Ok(_)) => None,
        };
        let failed = failed.or_else(|| {
            (!project_path.join(".git").is_file()).then(|| format!("it didn’t make a worktree at {}", project_path.display()))
        });
        if let Some(why) = failed {
            if project_path.join(".git").is_file() {
                let _ = self.git(run.project_root, ["worktree", "remove", "--force", &project_path.display().to_string()]).await;
            }
            let _ = std::fs::remove_dir_all(&folder);
            let tail: String = tail.lines().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            return Err(GitError::Invalid(format!("The project’s worktree command didn’t work: {why}.\n{tail}")));
        }
        let record = self.adopt(run.project_root, run.thread, &project_path, run.branch, run.base.unwrap_or("HEAD"), &run.extras).await?;
        Ok(WorktreeInfo { record, copied: Vec::new(), setup: None, notes: Vec::new() })
    }
}

/// The variables a layout command gets, under Orbit's names and T3 Code's
/// (so a `t3.json` layout script works unchanged).
pub fn layout_env(project_root: &Path, folder: &Path, project_path: &Path, branch: &str, base: Option<&str>, repos: &[String]) -> Vec<(String, String)> {
    let mut env = Vec::new();
    for prefix in ["ORBIT", "T3"] {
        env.push((format!("{prefix}_PROJECT_ROOT"), project_root.display().to_string()));
        env.push((format!("{prefix}_WORKTREE_ROOT"), folder.display().to_string()));
        env.push((format!("{prefix}_WORKTREE_PROJECT_PATH"), project_path.display().to_string()));
        env.push((format!("{prefix}_WORKTREE_BRANCH"), branch.to_owned()));
        env.push((format!("{prefix}_WORKTREE_BASE"), base.unwrap_or_default().to_owned()));
        env.push((format!("{prefix}_WORKTREE_REPOSITORIES"), repos.join("\n")));
    }
    env
}

/// The repositories linked into a thread folder (their `.git` is a file),
/// one or two folders down.
fn linked_repos(folder: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(folder) else { return out };
    for entry in entries.flatten() {
        // Links into the project folder are shared, not the thread's.
        if entry.file_type().is_ok_and(|k| k.is_symlink()) || !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().join(".git").is_file() {
            out.push(name);
            continue;
        }
        let Ok(inner) = std::fs::read_dir(entry.path()) else { continue };
        for sub in inner.flatten() {
            if !sub.file_type().is_ok_and(|k| k.is_symlink()) && sub.path().join(".git").is_file() {
                out.push(format!("{name}/{}", sub.file_name().to_string_lossy()));
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_commands_get_both_names_for_each_variable() {
        let env = layout_env(Path::new("/p"), Path::new("/w"), Path::new("/w/p"), "orbit/x", None, &["a".into(), "b".into()]);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("ORBIT_WORKTREE_PROJECT_PATH"), Some("/w/p"));
        assert_eq!(get("T3_WORKTREE_BRANCH"), Some("orbit/x"));
        assert_eq!(get("ORBIT_WORKTREE_BASE"), Some(""));
        assert_eq!(get("T3_WORKTREE_REPOSITORIES"), Some("a\nb"));
    }

    #[cfg(unix)]
    #[test]
    fn shared_files_are_linked_around_the_selected_repositories() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("p"), dir.path().join("t"));
        for d in ["api", "packages/web", "packages/docs", "notes"] {
            std::fs::create_dir_all(from.join(d)).unwrap();
        }
        std::fs::write(from.join("README.md"), "x").unwrap();
        std::fs::create_dir_all(&to).unwrap();
        link_shared(&from, &to, &["api".into(), "packages/web".into()], "");
        assert!(to.join("README.md").is_symlink());
        assert!(to.join("notes").is_symlink());
        assert!(!to.join("api").exists(), "a selected repository gets its own worktree");
        assert!(to.join("packages").is_dir() && !to.join("packages").is_symlink());
        assert!(to.join("packages/docs").is_symlink());
        assert!(!to.join("packages/web").exists());
    }
}
