//! How a project's new worktrees are made, beyond `git worktree add`:
//!
//! * **The checked-in file.** `orbit.toml` (`worktree_submodules`,
//!   `worktree_sparse`, `[worktree_layout]`) or T3 Code's `t3.json`
//!   (`worktreeSubmodules`, `worktreeSparsePatternsPath`, `worktreeLayout`),
//!   read when a worktree is made so the file in the repository is what
//!   counts. The project's own overrides (Settings › Projects › Worktrees)
//!   win over it.
//! * **Layout commands.** A checked-in `create` command makes the worktree
//!   instead of Orbit. It runs only once a person approved its exact text
//!   (Settings › Projects › Worktrees, or the prompt when a worktree is
//!   asked for), never for a thread an agent below Full access asked for,
//!   and for at most ten minutes.
//! * **Several repositories.** A project folder that isn't a repository but
//!   holds some gets a thread folder with a worktree of each chosen
//!   repository (remembered per project).
//! * **Agents below Full access.** A worktree an agent asked for
//!   (`Command::StartThread` with a parent) while its own thread is below
//!   Full access runs none of the project's scripts: no setup, no layout
//!   command, nothing on settle.

use std::path::{Path, PathBuf};

use orbit_proto::*;

use super::super::orchestrator::{Internal, Orchestrator};
use crate::git::{LayoutRun, NewWorktree, WorktreeExtras};

/// What a checked-in file says about worktrees.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CheckedIn {
    pub(crate) submodules: Option<Submodules>,
    /// A repository-relative file of sparse-checkout patterns.
    pub(crate) sparse_file: Option<String>,
    pub(crate) create: Option<String>,
    pub(crate) remove: Option<String>,
    /// Repositories (relative paths) left out of a multi-repo project.
    pub(crate) ignore_repositories: Vec<String>,
}

/// Reads the worktree keys of `orbit.toml`, else `t3.json`, at `root`.
pub(crate) fn checked_in(root: &Path) -> CheckedIn {
    let mut out = CheckedIn::default();
    if let Ok(text) = std::fs::read_to_string(root.join("t3.json"))
        && let Ok(value) = sonic_rs::from_str::<sonic_rs::Value>(&super::import::strip_json_comments(&text))
    {
        use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
        let str_at = |v: &sonic_rs::Value, key: &str| v.as_object().and_then(|o| o.get(&key)).and_then(|x| x.as_str()).map(str::to_owned);
        out.submodules = str_at(&value, "worktreeSubmodules").as_deref().and_then(Submodules::parse);
        out.sparse_file = str_at(&value, "worktreeSparsePatternsPath");
        if let Some(layout) = value.as_object().and_then(|o| o.get(&"worktreeLayout")) {
            out.create = str_at(layout, "create");
            out.remove = str_at(layout, "remove");
        }
        if let Some(list) = value.as_object().and_then(|o| o.get(&"ignoreRepositories")).and_then(|v| v.as_array()) {
            out.ignore_repositories = list.iter().filter_map(|v| v.as_str()).map(str::to_owned).collect();
        }
    }
    if let Ok(text) = std::fs::read_to_string(root.join("orbit.toml"))
        && let Ok(table) = toml::from_str::<toml::Table>(&text)
    {
        let s = |t: &toml::Table, key: &str| t.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        if let Some(mode) = s(&table, "worktree_submodules").as_deref().and_then(Submodules::parse) {
            out.submodules = Some(mode);
        }
        if let Some(file) = s(&table, "worktree_sparse") {
            out.sparse_file = Some(file);
        }
        if let Some(layout) = table.get("worktree_layout").and_then(|v| v.as_table()) {
            out.create = s(layout, "create");
            out.remove = s(layout, "remove");
        }
        if let Some(list) = table.get("ignore_repositories").and_then(|v| v.as_array()) {
            out.ignore_repositories = list.iter().filter_map(|v| v.as_str()).map(str::to_owned).collect();
        }
    }
    out.create = out.create.map(|c| c.trim().to_owned()).filter(|c| !c.is_empty());
    out.remove = out.remove.map(|c| c.trim().to_owned()).filter(|c| !c.is_empty());
    out
}

/// The patterns in a sparse-checkout file under `root`: one per line, `#`
/// comments and blank lines left out. A path leaving the repository reads
/// nothing.
pub(crate) fn sparse_patterns(root: &Path, file: &str) -> Vec<String> {
    let rel = Path::new(file.trim());
    if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Vec::new();
    }
    std::fs::read_to_string(root.join(rel))
        .map(|text| text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Which repositories a new worktree of a multi-repo project checks out:
/// the remembered choice (those still there), else all of them when there
/// are at most eight, else none.
pub(crate) fn chosen_repos(found: &[String], remembered: Option<&[String]>, ignored: &[String]) -> Vec<String> {
    let found: Vec<&String> = found.iter().filter(|r| !r.is_empty() && !ignored.contains(r)).collect();
    match remembered {
        Some(list) => found.into_iter().filter(|r| list.contains(r)).cloned().collect(),
        None if found.len() <= 8 => found.into_iter().cloned().collect(),
        None => Vec::new(),
    }
}

/// Marks a note (not a copied file) among a new worktree's copied files.
pub(crate) const NOTE: char = '\u{1}';


impl Orchestrator {
    /// What a project adds to every worktree made for `thread`: its
    /// environment, its shared files (beside `.worktreeinclude`), its port
    /// count, the blocks other threads hold (this thread's own goes), and
    /// how submodules, sparse patterns and the remote base are handled.
    pub(crate) fn worktree_extras(&self, project: ProjectId, thread: ThreadId) -> WorktreeExtras {
        let config = self.project_config(project);
        let own = self.thread_prefs().worktrees.project(Some(project));
        let root = self.store.project(project).map(|p| PathBuf::from(&p.path)).unwrap_or_default();
        let file = checked_in(&root);
        let sparse = if !own.sparse.is_empty() {
            own.sparse.clone()
        } else {
            file.sparse_file.as_deref().map(|f| sparse_patterns(&root, f)).unwrap_or_default()
        };
        WorktreeExtras {
            env: config.env.iter().map(|v| (v.name.clone(), v.value.clone())).collect(),
            include: config.include.clone(),
            ports: (config.ports > 0).then_some(config.ports),
            reserved: self.thread_port_blocks(Some(thread)),
            from_origin: Some(self.starts_from_origin(project)),
            submodules: own.submodules.or(file.submodules).unwrap_or_default(),
            sparse,
        }
    }

    /// Whether `thread`'s worktree was asked for by an agent below Full
    /// access: the project's scripts don't run in it.
    pub(crate) fn scripts_refused(&self, thread: ThreadId) -> bool {
        self.lifecycle.state.meta(thread).is_some_and(|m| m.scripts_refused)
    }

    /// Marks a thread an agent started on a worktree from a thread below
    /// Full access.
    pub(crate) fn refuse_scripts(&mut self, thread: ThreadId) {
        let mut next = self.lifecycle.state.clone();
        super::super::lifecycle::set_meta(&mut next, thread, |m| m.scripts_refused = true);
        if let Err(e) = self.set_threads_state(next) {
            log::warn!("{e}");
        }
    }

    /// Refuses a new worktree for `project` up front when its checked-in
    /// command isn't approved (or `thread` may not run it).
    pub(crate) fn check_layout(&self, project: &Project, refused: bool) -> Result<(), String> {
        let file = checked_in(Path::new(&project.path));
        let Some(create) = file.create else { return Ok(()) };
        if refused {
            return Err("This project makes its worktrees with a checked-in command, which runs only for a thread in Full access.".into());
        }
        if !self.thread_prefs().worktrees.approved(project.id, LayoutKind::Create, &create) {
            return Err(format!("The project’s checked-in worktree command `{create}` {LAYOUT_NOT_APPROVED}."));
        }
        Ok(())
    }

    /// The checked-in remove command of `project`, when approved.
    pub(crate) fn approved_layout_remove(&self, project: Option<ProjectId>) -> Option<String> {
        let project = self.store.project(project?)?;
        let remove = checked_in(Path::new(&project.path)).remove?;
        self.thread_prefs().worktrees.approved(project.id, LayoutKind::Remove, &remove).then_some(remove)
    }

    /// Makes a thread's worktree in the background: with the project's
    /// checked-in command, as a multi-repo thread folder, or with `git
    /// worktree add` (on `branch`, made from `base` or checked out if it
    /// exists, at `path` or the configured place).
    /// [`Internal::WorktreeReady`] reports back; setup then runs in a
    /// terminal.
    pub(crate) fn spawn_worktree(&mut self, thread: ThreadId, project: Project, branch: String, base: Option<String>, path: Option<PathBuf>) {
        let (git, tx) = (self.git.clone(), self.internal_tx.clone());
        let extras = self.worktree_extras(project.id, thread);
        let root = PathBuf::from(&project.path);
        let file = checked_in(&root);
        let refused = self.scripts_refused(thread);
        let layout = match (&file.create, path.is_some()) {
            // Making a missing worktree again goes through git, at its place.
            (Some(create), false) => match self.check_layout(&project, refused) {
                Ok(()) => Some(create.clone()),
                Err(message) => {
                    let _ = crossfire::BlockingTxTrait::send(&tx, Internal::WorktreeReady { thread, result: Err(message), setup_log: None, copied: Vec::new() });
                    return;
                }
            },
            _ => None,
        };
        let multi = !root.join(".git").exists();
        let repos = if multi && layout.is_none() {
            let own = self.thread_prefs().worktrees.project(Some(project.id));
            let found = super::super::git_actions::workspace_repos(&root);
            chosen_repos(&found, own.repos.as_deref(), &file.ignore_repositories)
        } else {
            Vec::new()
        };
        self.workspaces.worktrees.setup_pending.insert(thread);
        tokio::spawn(async move {
            let made = if let Some(command) = layout {
                let run = LayoutRun { command: &command, project_root: &root, thread, branch: &branch, base: base.as_deref(), repos: &repos, extras };
                git.create_layout_worktree(run).await
            } else if multi {
                git.create_multi_worktree(&root, thread, &branch, base.as_deref(), &repos, extras).await
            } else {
                let spec = NewWorktree { project_root: root.clone(), thread, branch, base, path, setup: None };
                git.create_worktree_with(spec, extras, &mut |_, _| {}).await
            };
            let (result, copied) = match made {
                Ok(info) => {
                    for note in &info.notes {
                        log::info!("worktree of {thread}: {note}");
                    }
                    let mut copied = info.copied;
                    // Notes ride along with the copied files' notice.
                    copied.extend(info.notes.into_iter().map(|n| format!("{NOTE}{n}")));
                    (
                        Ok(Workspace {
                            branch: Some(info.record.branch.clone()),
                            worktree: Some(info.record.path.display().to_string()),
                            port_base: Some(info.record.port_base),
                        }),
                        copied,
                    )
                }
                Err(err) => (Err(format!("Couldn’t create the worktree: {err}")), Vec::new()),
            };
            let _ = tx.send(Internal::WorktreeReady { thread, result, setup_log: None, copied });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checked_in_file_names_submodules_sparse_and_layout() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(checked_in(dir.path()), CheckedIn::default());
        std::fs::write(
            dir.path().join("t3.json"),
            r#"{ // T3 Code
                "worktreeSubmodules": "none",
                "worktreeSparsePatternsPath": "sparse.txt",
                "worktreeLayout": { "create": " ./new.sh ", "remove": "" },
                "ignoreRepositories": ["vendor/big"]
            }"#,
        )
        .unwrap();
        let t3 = checked_in(dir.path());
        assert_eq!(t3.submodules, Some(Submodules::Skip));
        assert_eq!(t3.sparse_file.as_deref(), Some("sparse.txt"));
        assert_eq!((t3.create.as_deref(), t3.remove.as_deref()), (Some("./new.sh"), None));
        assert_eq!(t3.ignore_repositories, vec!["vendor/big".to_owned()]);
        // orbit.toml wins.
        std::fs::write(dir.path().join("orbit.toml"), "worktree_submodules = \"top-level\"\n[worktree_layout]\ncreate = \"make wt\"\n").unwrap();
        let both = checked_in(dir.path());
        assert_eq!(both.submodules, Some(Submodules::TopLevel));
        assert_eq!(both.create.as_deref(), Some("make wt"));
        std::fs::write(dir.path().join("sparse.txt"), "# docs only\n/docs/\n\n/README.md\n").unwrap();
        assert_eq!(sparse_patterns(dir.path(), "sparse.txt"), vec!["/docs/".to_owned(), "/README.md".to_owned()]);
        assert!(sparse_patterns(dir.path(), "../etc/passwd").is_empty());
    }

    #[test]
    fn repositories_default_to_all_of_a_few_and_remember_the_choice() {
        let found: Vec<String> = ["api", "web", "vendor/big"].iter().map(|s| s.to_string()).collect();
        assert_eq!(chosen_repos(&found, None, &["vendor/big".into()]), vec!["api", "web"]);
        assert_eq!(chosen_repos(&found, Some(&["web".into(), "gone".into()]), &[]), vec!["web"]);
        let many: Vec<String> = (0..9).map(|i| format!("r{i}")).collect();
        assert!(chosen_repos(&many, None, &[]).is_empty(), "none by default past eight");
    }
}
