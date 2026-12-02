//! Where a thread works: moving an idle thread to another project, and
//! recovering a thread whose folder is gone.
//!
//! * **Move to project** ([`ThreadsCommand::MoveToProject`]): the thread
//!   keeps its conversation and its link; its next turn runs in the
//!   destination's folder with a summary of the conversation (an agent's
//!   session belongs to the folder it ran in), and no file moves.
//! * **A missing folder.** A message to a thread whose project checkout is
//!   gone (moved, deleted, an unmounted drive), or whose worktree is gone
//!   with no project left to make it again from, waits instead of failing:
//!   the thread's live state names the folder, and the client offers to
//!   point the project at its new place, choose the worktree's folder,
//!   continue without a project, or check again
//!   ([`ThreadsCommand::Relocate`]).

use std::path::{Path, PathBuf};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Orchestrator};
use super::sessions::{HANDOFF_TOKENS, build_handoff};
use crate::provider::SessionInput;

/// The folder `thread` can't work without, when it is gone: its project's
/// checkout (with no worktree, or a worktree that can't be made again from
/// it), else nothing. A worktree whose project is still there is made again
/// on the next message (`workspaces/worktrees.rs`).
pub(crate) fn missing_folder(thread: &Thread, project_path: Option<&Path>) -> Option<String> {
    let project = project_path?;
    if project.is_dir() {
        return None;
    }
    match thread.workspace.worktree.as_deref() {
        Some(worktree) if Path::new(worktree).is_dir() => None,
        Some(worktree) => Some(worktree.to_owned()),
        None => Some(project.display().to_string()),
    }
}

impl Orchestrator {
    /// Before a message: a thread whose folder is gone for good holds its
    /// queue and says so. Returns whether the message must wait.
    pub(crate) fn pause_if_folder_missing(&mut self, thread: &Thread) -> bool {
        let project_path = thread.project.and_then(|p| self.store.project(p)).map(|p| PathBuf::from(&p.path));
        let Some(folder) = missing_folder(thread, project_path.as_deref()) else {
            return false;
        };
        let first = self.runtimes.get(&thread.id).is_none_or(|r| r.missing.as_deref() != Some(folder.as_str()));
        self.runtimes.entry(thread.id).or_default().missing = Some(folder.clone());
        if first {
            self.notice(thread.id, NoticeLevel::Warning, format!("The folder this thread works in is gone: {folder}. Messages wait until you choose where to work."));
        }
        self.publish_live(thread.id);
        true
    }

    /// Ends the agent's process and lets its next turn start in another
    /// folder with a summary of the conversation.
    fn restart_elsewhere(&mut self, thread: ThreadId) {
        if let Some(runtime) = self.runtimes.get_mut(&thread) {
            if let Some(session) = runtime.session.take() {
                session.send(SessionInput::Shutdown);
            }
            runtime.resume_at = None;
        }
        let Some(record) = self.store.thread(thread).cloned() else { return };
        self.update_thread(thread, |t| t.session = None);
        if record.turns == 0 {
            return;
        }
        let Ok(timeline) = self.store.load_timeline(thread) else { return };
        let items: Vec<Item> = timeline.items().iter().filter(|i| i.status != ItemStatus::Queued).cloned().collect();
        let name = self.display_name(&self.instance_of(&record.config));
        let mut handoff = build_handoff(&items, &name, &name, HANDOFF_TOKENS);
        handoff.context = format!(
            "[The thread moved to another folder]\nThis conversation continues in a different folder than before; \
             files mentioned below may be elsewhere.\n\n{}",
            handoff.context
        );
        self.runtimes.entry(thread).or_default().handoff = Some(handoff.context);
    }

    /// `ThreadsCommand::MoveToProject`.
    pub(crate) fn move_to_project(&mut self, thread: ThreadId, project: ProjectId) -> CommandResult {
        let record = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
        let destination = self.store.project(project).cloned().ok_or("That project no longer exists.")?;
        if record.side {
            return Err("A side chat moves with its thread.".into());
        }
        if record.project == Some(project) {
            return Err(format!("This thread is already in {}.", destination.name));
        }
        let runtime = self.runtimes.get(&thread);
        if record.status.is_busy() || runtime.is_some_and(|r| r.turn.is_some() || r.checkpointing || !r.background.is_empty() || !r.queue.is_empty()) {
            return Err("Only an idle thread can move. Wait for it to finish, or stop it first.".into());
        }
        let from = record
            .project
            .and_then(|p| self.store.project(p))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "its scratch folder".into());
        self.store.load_timeline(thread).map_err(|e| e.to_string())?;
        let mut moving = vec![thread];
        moving.extend(self.side_chats(thread));
        for id in &moving {
            self.restart_elsewhere(*id);
            self.update_thread(*id, |t| {
                t.project = Some(project);
                t.workspace = Workspace::default();
            });
            if let Some(runtime) = self.runtimes.get_mut(id) {
                runtime.missing = None;
            }
        }
        // Its own ports in the new place.
        self.ensure_ports(thread);
        self.lifecycle(thread, Lifecycle::MovedProject { from, to: destination.name.clone() });
        if self.open.contains(&thread) {
            self.watch_workspace(thread);
        }
        self.publish_live(thread);
        self.release_idle_timeline(thread);
        Ok(Reply::Done)
    }

    /// `ThreadsCommand::Relocate`.
    pub(crate) fn relocate(&mut self, thread: ThreadId, to: Relocation) -> CommandResult {
        let record = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
        let folder = |path: &str| -> Result<PathBuf, String> {
            let path = PathBuf::from(path.trim());
            if !path.is_absolute() {
                return Err(format!("“{}” isn’t a full path.", path.display()));
            }
            if !path.is_dir() {
                return Err(format!("“{}” isn’t a folder.", path.display()));
            }
            Ok(std::fs::canonicalize(&path).unwrap_or(path))
        };
        self.store.load_timeline(thread).map_err(|e| e.to_string())?;
        match to {
            Relocation::CheckAgain => {
                let project_path = record.project.and_then(|p| self.store.project(p)).map(|p| PathBuf::from(&p.path));
                if let Some(still) = missing_folder(&record, project_path.as_deref()) {
                    return Err(format!("{still} is still missing."));
                }
            }
            Relocation::ProjectFolder(path) => {
                let path = folder(&path)?;
                let project = record.project.and_then(|p| self.store.project(p)).cloned().ok_or("This thread has no project.")?;
                let path = path.display().to_string();
                if self.store.projects().iter().any(|p| p.id != project.id && p.path == path) {
                    return Err(format!("{path} is already another project."));
                }
                self.emit(Event::ProjectUpserted(Box::new(Project { path: path.clone(), ..project.clone() })));
                // Every thread of the project that worked in the old folder
                // starts its next turn in the new one.
                let others: Vec<ThreadId> = self
                    .store
                    .threads()
                    .filter(|t| t.project == Some(project.id) && t.workspace.worktree.is_none())
                    .map(|t| t.id)
                    .collect();
                for id in others {
                    if let Some(session) = self.runtimes.get_mut(&id).and_then(|r| r.session.take()) {
                        session.send(SessionInput::Shutdown);
                    }
                }
                self.watch_projects();
                self.notice(thread, NoticeLevel::Info, format!("{} now lives in {path}.", project.name));
            }
            Relocation::Worktree(path) => {
                let path = folder(&path)?;
                let branch = super::git_actions::head_branch(&path).or_else(|| {
                    // A linked worktree's HEAD is in the repository's own
                    // folder; read the branch from git's file there.
                    let link = std::fs::read_to_string(path.join(".git")).ok()?;
                    let gitdir = PathBuf::from(link.trim().strip_prefix("gitdir: ")?);
                    let head = std::fs::read_to_string(gitdir.join("HEAD")).ok()?;
                    head.trim().strip_prefix("ref: refs/heads/").map(str::to_owned)
                });
                self.restart_elsewhere(thread);
                let shown = path.display().to_string();
                self.update_thread(thread, |t| {
                    t.workspace.worktree = Some(shown.clone());
                    if branch.is_some() {
                        t.workspace.branch = branch.clone();
                    }
                });
                self.notice(thread, NoticeLevel::Info, format!("Working in {shown} from now on."));
            }
            Relocation::Scratch => {
                self.restart_elsewhere(thread);
                let mut moving = vec![thread];
                moving.extend(self.side_chats(thread));
                for id in moving {
                    self.update_thread(id, |t| {
                        t.project = None;
                        t.workspace = Workspace::default();
                    });
                }
                self.notice(thread, NoticeLevel::Info, "Continuing without a project, in an empty scratch folder.".into());
            }
        }
        if let Some(runtime) = self.runtimes.get_mut(&thread) {
            runtime.missing = None;
        }
        if self.open.contains(&thread) {
            self.watch_workspace(thread);
        }
        self.publish_live(thread);
        let thread_now = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
        // Still nowhere to work (a project folder pointed at, a worktree
        // still gone): the messages keep waiting.
        if !self.pause_if_folder_missing(&thread_now) && !self.restore_worktree_if_missing(&thread_now) {
            self.start_next_queued(thread);
        }
        self.release_idle_timeline(thread);
        Ok(Reply::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_folder_that_cant_come_back_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("app");
        std::fs::create_dir(&project).unwrap();
        let gone = dir.path().join("gone");
        let local = Thread::default();
        assert_eq!(missing_folder(&local, Some(&project)), None);
        assert_eq!(missing_folder(&local, Some(&gone)), Some(gone.display().to_string()));
        assert_eq!(missing_folder(&local, None), None, "a scratch thread always has its folder");
        // A missing worktree comes back from its project...
        let worktree = Thread { workspace: Workspace { worktree: Some(dir.path().join("wt").display().to_string()), ..Default::default() }, ..Default::default() };
        assert_eq!(missing_folder(&worktree, Some(&project)), None);
        // ...unless the project is gone too.
        assert_eq!(missing_folder(&worktree, Some(&gone)), Some(dir.path().join("wt").display().to_string()));
        let present = Thread { workspace: Workspace { worktree: Some(project.display().to_string()), ..Default::default() }, ..Default::default() };
        assert_eq!(missing_folder(&present, Some(&gone)), None, "a worktree still there works without its project");
    }
}
