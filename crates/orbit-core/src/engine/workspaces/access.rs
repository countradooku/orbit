//! Projects' own access levels for new threads, and new projects made from
//! scratch.
//!
//! A project's level lives in `<data>/project-access.bin`, beside the
//! logged [`ProjectConfig`] (whose layout stays as it is): one version byte,
//! then the `(project, level)` pairs in Orbit's wire format. A project
//! without a level follows Settings › Agents. Levels are never
//! [`Access::Full`], as the global default is not; they go out as
//! [`Event::ProjectAccess`] and in the snapshot.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use orbit_proto::*;

use super::super::orchestrator::{CommandResult, Orchestrator, Outcome};

pub(crate) const FILE: &str = "project-access.bin";
const VERSION: u8 = 1;

pub(crate) fn load(path: &Path) -> HashMap<ProjectId, Access> {
    let Ok(bytes) = std::fs::read(path) else { return HashMap::new() };
    match bytes.split_first() {
        Some((&VERSION, rest)) => decode::<Vec<(ProjectId, Access)>>(rest)
            .map(|pairs| pairs.into_iter().collect())
            .unwrap_or_else(|e| {
                log::warn!("{}: unreadable ({e}); projects follow the default access", path.display());
                HashMap::new()
            }),
        _ => HashMap::new(),
    }
}

fn save(path: &Path, levels: &HashMap<ProjectId, Access>) -> std::io::Result<()> {
    let mut pairs: Vec<(ProjectId, Access)> = levels.iter().map(|(p, a)| (*p, *a)).collect();
    pairs.sort_by_key(|(p, _)| p.0);
    let mut bytes = vec![VERSION];
    encode_into(&pairs, &mut bytes);
    let tmp = path.with_extension("bin.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

impl Orchestrator {
    /// Every project's own level, for the snapshot.
    pub(crate) fn project_access_snapshot(&self) -> Vec<(ProjectId, Access)> {
        let mut pairs: Vec<(ProjectId, Access)> = self.workspaces.access.iter().map(|(p, a)| (*p, *a)).collect();
        pairs.sort_by_key(|(p, _)| p.0);
        pairs
    }

    /// `WorkspaceCommand::SetAccess`.
    pub(crate) fn set_project_access(&mut self, project: ProjectId, access: Option<Access>) -> CommandResult {
        if self.store.project(project).is_none() {
            return Err("That project no longer exists.".into());
        }
        let access = access.map(Access::for_new_thread);
        if self.workspaces.access.get(&project).copied() == access {
            return Ok(Reply::Done);
        }
        let mut next = self.workspaces.access.clone();
        match access {
            Some(level) => next.insert(project, level),
            None => next.remove(&project),
        };
        save(&self.store.dir().join(FILE), &next).map_err(|e| format!("Couldn’t save the project’s access level: {e}"))?;
        self.workspaces.access = next;
        self.emit(Event::ProjectAccess { project, access });
        Ok(Reply::Done)
    }

    /// A removed project's level goes with it.
    pub(crate) fn forget_project_access(&mut self, project: ProjectId) {
        if self.workspaces.access.remove(&project).is_some() {
            if let Err(e) = save(&self.store.dir().join(FILE), &self.workspaces.access) {
                log::warn!("couldn’t save the projects’ access levels: {e}");
            }
            self.emit(Event::ProjectAccess { project, access: None });
        }
    }

    /// `WorkspaceCommand::NewProject`: the folder and `git init` off the
    /// engine thread, then the project is added.
    pub(crate) fn new_project(&mut self, parent: String, name: String) -> Outcome {
        if let Some(problem) = new_project_name_error(&name) {
            return Outcome::Ready(Err(problem.into()));
        }
        let folder = match parent_folder(&parent) {
            Ok(parent) => parent.join(name.trim()),
            Err(problem) => return Outcome::Ready(Err(problem)),
        };
        let (git, tx) = (self.git.clone(), self.internal_tx.clone());
        Outcome::Deferred(Box::pin(async move {
            let at = folder.clone();
            let init = async move {
                // The user's own `init.defaultBranch` when set, else `main`
                // (not git's older `master` default).
                let configured = git.git(&at, ["config", "--get", "init.defaultBranch"]).await.ok();
                let branch = initial_branch(configured.as_deref());
                git.git(&at, ["init", "-q", &format!("--initial-branch={branch}")]).await.map(drop).map_err(|e| e.to_string())
            };
            init_project_folder(&folder, init).await?;
            let path = folder.display().to_string();
            super::super::forge::on_engine(&tx, move |o| o.add_project(&path)).await
        }))
    }
}

/// The branch a new project's repository starts on: what `git config
/// init.defaultBranch` printed, else `main`.
fn initial_branch(configured: Option<&[u8]>) -> String {
    let configured = configured.map(|out| String::from_utf8_lossy(out).trim().to_owned()).unwrap_or_default();
    if configured.is_empty() || configured.chars().any(|c| c.is_whitespace() || c.is_control()) {
        "main".into()
    } else {
        configured
    }
}

/// The folder a new project goes in: a full path on this computer, `~`
/// being its home folder (as the dialog shows paths).
pub(super) fn parent_folder(parent: &str) -> Result<PathBuf, String> {
    let parent = parent.trim();
    let expanded = match (parent, parent.strip_prefix("~/"), std::env::home_dir()) {
        ("~", _, Some(home)) => home,
        (_, Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(parent),
    };
    if expanded.is_absolute() {
        Ok(expanded)
    } else {
        Err(format!("“{parent}” isn’t a full path: pick the folder to make the project in."))
    }
}

/// Makes `folder` and runs `init` (git init) in it. When `init` fails, a
/// folder this made goes again if it is still empty, so a failed attempt
/// leaves nothing behind; the message says so.
async fn init_project_folder(folder: &Path, init: impl Future<Output = Result<(), String>>) -> Result<(), String> {
    let at = folder.to_owned();
    let made = tokio::task::spawn_blocking(move || make_folder(&at)).await.map_err(|e| e.to_string())??;
    let Err(problem) = init.await else { return Ok(()) };
    let problem = format!("Couldn’t run git init: {problem}");
    if made == Made::Created {
        let at = folder.to_owned();
        let removed = tokio::task::spawn_blocking(move || remove_if_empty(&at)).await.unwrap_or(false);
        if removed {
            return Err(format!("{problem}. The folder Orbit made for it was removed."));
        }
        return Err(format!("{problem}. Orbit left “{}” in place: it isn’t empty.", folder.display()));
    }
    Err(problem)
}

/// Removes `folder` when it holds nothing; whether it did.
fn remove_if_empty(folder: &Path) -> bool {
    // `remove_dir` itself refuses a folder with anything in it.
    std::fs::read_dir(folder).is_ok_and(|mut d| d.next().is_none()) && std::fs::remove_dir(folder).is_ok()
}

/// Whether [`make_folder`] made the folder or found it empty.
#[derive(Debug, PartialEq, Eq)]
enum Made {
    Created,
    WasEmpty,
}

/// Makes `folder` in its parent, which must exist; one that exists must be
/// an empty folder.
fn make_folder(folder: &Path) -> Result<Made, String> {
    let parent = folder.parent().ok_or("Pick a folder to make the project in.")?;
    if !parent.is_dir() {
        return Err(format!("“{}” is not a folder.", parent.display()));
    }
    if folder.exists() {
        let empty = folder.is_dir() && std::fs::read_dir(folder).map(|mut d| d.next().is_none()).unwrap_or(false);
        if !empty {
            return Err(format!("“{}” already exists. Add it with Add project, or pick another name.", folder.display()));
        }
        return Ok(Made::WasEmpty);
    }
    std::fs::create_dir(folder).map(|_| Made::Created).map_err(|e| format!("Couldn’t make “{}”: {e}", folder.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_survive_a_restart_and_an_unreadable_file_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert!(load(&path).is_empty());
        let levels: HashMap<ProjectId, Access> = [(ProjectId(7), Access::Readonly), (ProjectId(9), Access::AutoEdit)].into();
        save(&path, &levels).unwrap();
        assert_eq!(load(&path), levels);
        std::fs::write(&path, [VERSION, 0xff, 0xff]).unwrap();
        assert!(load(&path).is_empty());
    }

    #[test]
    fn a_new_repository_starts_on_the_users_default_branch_else_main() {
        assert_eq!(initial_branch(None), "main");
        assert_eq!(initial_branch(Some(b"")), "main");
        assert_eq!(initial_branch(Some(b"trunk\n")), "trunk");
        assert_eq!(initial_branch(Some(b"two words")), "main");
    }

    #[test]
    fn a_new_projects_parent_is_a_full_path_and_tilde_is_home() {
        let home = std::env::home_dir().expect("a home folder");
        assert_eq!(parent_folder(" ~/Code ").unwrap(), home.join("Code"));
        assert_eq!(parent_folder("~").unwrap(), home);
        assert!(parent_folder("Code").is_err(), "relative to nothing the user can see");
        assert!(parent_folder("").is_err());
        let full = if cfg!(windows) { "C:\\Code" } else { "/srv/code" };
        assert_eq!(parent_folder(full).unwrap(), PathBuf::from(full));
    }

    #[test]
    fn a_new_project_folder_must_be_new_or_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(make_folder(&dir.path().join("fresh")), Ok(Made::Created));
        assert_eq!(make_folder(&dir.path().join("fresh")), Ok(Made::WasEmpty), "an empty folder is fine");
        std::fs::write(dir.path().join("fresh/README.md"), "hi").unwrap();
        assert!(make_folder(&dir.path().join("fresh")).unwrap_err().contains("already exists"));
        assert!(make_folder(&dir.path().join("missing/inner")).is_err(), "the parent must exist");
    }

    #[test]
    fn a_failed_git_init_takes_away_only_the_empty_folder_orbit_made() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let failing = || async { Err::<(), String>("git: not found".into()) };
        // Made for it and still empty: gone, and the message says so.
        let fresh = dir.path().join("fresh");
        let err = rt.block_on(init_project_folder(&fresh, failing())).unwrap_err();
        assert!(err.starts_with("Couldn’t run git init: git: not found") && err.contains("removed"), "{err}");
        assert!(!fresh.exists());
        // Something was written meanwhile: kept.
        let partial = dir.path().join("partial");
        let writes = {
            let partial = partial.clone();
            async move {
                std::fs::create_dir(partial.join(".git")).unwrap();
                Err::<(), String>("disk full".into())
            }
        };
        let err = rt.block_on(init_project_folder(&partial, writes)).unwrap_err();
        assert!(err.contains("isn’t empty"), "{err}");
        assert!(partial.join(".git").is_dir());
        // An empty folder that was there before stays, whatever happens.
        let before = dir.path().join("before");
        std::fs::create_dir(&before).unwrap();
        let err = rt.block_on(init_project_folder(&before, failing())).unwrap_err();
        assert_eq!(err, "Couldn’t run git init: git: not found");
        assert!(before.is_dir());
        // And when git init works, the folder stays.
        let ok = dir.path().join("ok");
        rt.block_on(init_project_folder(&ok, async { Ok(()) })).unwrap();
        assert!(ok.is_dir());
    }
}
