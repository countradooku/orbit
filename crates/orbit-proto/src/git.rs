//! Git actions on a thread's checkout: branches, commit, pull, sync,
//! publish and init, carried by `Command::Git`.
//!
//! These are deterministic buttons, not agent steps. Each long action
//! records its step and the last line git printed, so the control that
//! started it can show progress ([`GitCommand::Progress`]) without a stream
//! of events.

use bitcode::{Decode, Encode};

use crate::ids::*;
use crate::model::FileChange;
use crate::wire::DiffScope;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum GitCommand {
    /// The branches the thread's checkout can switch to, with what the
    /// branch selector shows about each. Replies [`GitReply::Branches`].
    Branches { thread: ThreadId },
    /// Switches the thread's checkout to `branch`. With `create`, the
    /// branch is new and starts from `from` (the current commit when
    /// `None`). A remote branch (`origin/topic`) is checked out as a local
    /// branch tracking it. Uncommitted work comes along, as with
    /// `git switch`; the thread's branch is updated.
    Switch { thread: ThreadId, branch: String, create: bool, from: Option<String> },
    /// Fast-forwards the branch from its upstream (`git pull --ff-only`).
    Pull { thread: ThreadId },
    /// Pulls (rebasing local commits onto the upstream), then pushes.
    Sync { thread: ThreadId },
    /// Pushes a branch that has no upstream yet and sets one.
    /// Replies `Reply::Text` naming where it went (`origin/topic`).
    Publish { thread: ThreadId },
    /// Turns the project's folder into a git repository with a first
    /// commit of what is there.
    Init { project: ProjectId },
    /// Commits `paths` (every change when empty) with `message`. With
    /// `branch`, a new branch is created from the current commit first and
    /// the commit lands there. Pushes afterwards when `push`.
    Commit { thread: ThreadId, message: String, paths: Vec<String>, branch: Option<String>, push: bool },
    /// The checkout's branch and changed files, for the commit dialog.
    /// Replies [`GitReply::Status`].
    Status { thread: ThreadId },
    /// The git action running on the thread now, or the last one if it
    /// finished in the last minute. Replies [`GitReply::Progress`].
    Progress { thread: ThreadId },
    /// One file's diff for a review scope with `context` unchanged lines
    /// around each change (a large number shows the whole file), so the
    /// review can expand the context it hides. Replies `Reply::Diff`.
    FileContext { thread: ThreadId, scope: DiffScope, path: String, context: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum GitReply {
    Branches(Vec<BranchInfo>),
    Status(Box<GitStatus>),
    Progress(Option<GitProgress>),
}

/// A branch as the branch selector shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct BranchInfo {
    /// `topic`, or `origin/topic` for a remote branch.
    pub name: String,
    pub remote: bool,
    /// Checked out in the thread's checkout.
    pub current: bool,
    /// The project's default branch.
    pub default: bool,
    /// Checked out in another working tree (it can't be switched to here).
    pub worktree: Option<String>,
    /// The branch it tracks (`origin/topic`).
    pub upstream: Option<String>,
    /// The last commit's time, Unix ms (0 when unknown).
    pub updated_ms: u64,
}

/// A checkout's branch and changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct GitStatus {
    pub branch: Option<String>,
    /// The project's default branch, when known.
    pub default_branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub files: Vec<FileChange>,
}

impl GitStatus {
    /// Committing here would land on the default branch.
    pub fn on_default(&self) -> bool {
        matches!((&self.branch, &self.default_branch), (Some(b), Some(d)) if b == d)
    }
}

/// One step of a git action, in the order a "commit, push and open a pull
/// request" goes through them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum GitStep {
    #[default]
    Branch,
    Commit,
    Pull,
    Push,
    PullRequest,
    Init,
}

impl GitStep {
    /// What the step is doing, as a progress label.
    pub fn label(self) -> &'static str {
        match self {
            GitStep::Branch => "Switching branch",
            GitStep::Commit => "Committing",
            GitStep::Pull => "Pulling",
            GitStep::Push => "Pushing",
            GitStep::PullRequest => "Opening pull request",
            GitStep::Init => "Creating repository",
        }
    }
}

/// Where a git action is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct GitProgress {
    pub step: GitStep,
    /// When the action started, Unix ms.
    pub started_ms: u64,
    /// The last line git printed (progress counters included).
    pub line: String,
    /// When it finished, Unix ms; 0 while it runs.
    pub finished_ms: u64,
    /// Why it failed; `None` when it worked or still runs.
    pub error: Option<String>,
}

impl GitProgress {
    pub fn running(&self) -> bool {
        self.finished_ms == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};

    #[test]
    fn git_commands_and_replies_round_trip() {
        let command = GitCommand::Commit {
            thread: ThreadId(3),
            message: "Fix it".into(),
            paths: vec!["src/a.rs".into()],
            branch: Some("fix".into()),
            push: true,
        };
        assert_eq!(decode::<GitCommand>(&encode(&command)).unwrap(), command);
        let reply = GitReply::Progress(Some(GitProgress { step: GitStep::Push, started_ms: 5, line: "Writing objects: 100%".into(), ..Default::default() }));
        assert_eq!(decode::<GitReply>(&encode(&reply)).unwrap(), reply);
    }

    #[test]
    fn the_default_branch_is_recognized() {
        let mut s = GitStatus { branch: Some("main".into()), default_branch: Some("main".into()), ..Default::default() };
        assert!(s.on_default());
        s.branch = Some("topic".into());
        assert!(!s.on_default());
        s.default_branch = None;
        assert!(!s.on_default());
    }
}
