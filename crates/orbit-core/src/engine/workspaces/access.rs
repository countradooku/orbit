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
            let made = folder.clone();
            tokio::task::spawn_blocking(move || make_folder(&made)).await.map_err(|e| e.to_string())??;
            git.git(&folder, ["init", "-q"]).await.map_err(|e| format!("Couldn’t run git init: {e}"))?;
            let path = folder.display().to_string();
            super::super::forge::on_engine(&tx, move |o| o.add_project(&path)).await
        }))
    }
}

/// The folder a new project goes in: a full path on this computer, `~`
/// being its home folder (as the dialog shows paths).
fn parent_folder(parent: &str) -> Result<PathBuf, String> {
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

/// Makes `folder` in its parent, which must exist; one that exists must be
/// an empty folder.
fn make_folder(folder: &Path) -> Result<(), String> {
    let parent = folder.parent().ok_or("Pick a folder to make the project in.")?;
    if !parent.is_dir() {
        return Err(format!("“{}” is not a folder.", parent.display()));
    }
    if folder.exists() {
        let empty = folder.is_dir() && std::fs::read_dir(folder).map(|mut d| d.next().is_none()).unwrap_or(false);
        if !empty {
            return Err(format!("“{}” already exists. Add it with Add project, or pick another name.", folder.display()));
        }
        return Ok(());
    }
    std::fs::create_dir(folder).map_err(|e| format!("Couldn’t make “{}”: {e}", folder.display()))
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
        assert!(make_folder(&dir.path().join("fresh")).is_ok());
        assert!(make_folder(&dir.path().join("fresh")).is_ok(), "an empty folder is fine");
        std::fs::write(dir.path().join("fresh/README.md"), "hi").unwrap();
        assert!(make_folder(&dir.path().join("fresh")).unwrap_err().contains("already exists"));
        assert!(make_folder(&dir.path().join("missing/inner")).is_err(), "the parent must exist");
    }
}
