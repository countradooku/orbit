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

/// Words in a push's error when the repository has a push hook nobody
/// approved: the client offers to review it ([`GitCommand::Hooks`]).
pub const HOOK_NOT_APPROVED: &str = "hasn’t been approved to run from Orbit";

/// Whether an error is a push refused for an unapproved hook.
pub fn is_hook_refusal(error: &str) -> bool {
    error.contains(HOOK_NOT_APPROVED)
}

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
    /// With `expected`, the branch the user saw: the action fails, changing
    /// nothing, when the checkout is on another branch by now, and pushes
    /// that branch by name rather than whatever is checked out.
    Sync { thread: ThreadId, expected: Option<String> },
    /// Pushes a branch that has no upstream yet and sets one.
    /// Replies `Reply::Text` naming where it went (`origin/topic`).
    /// `expected` as for [`GitCommand::Sync`].
    Publish { thread: ThreadId, expected: Option<String> },
    /// Turns the project's folder into a git repository with a first
    /// commit of what is there.
    Init { project: ProjectId },
    /// Commits `paths` (every change when empty) with `message`. With
    /// `branch`, a new branch is created from the current commit first and
    /// the commit lands there. Pushes afterwards when `push`. With
    /// `expected`, the branch the user confirmed: nothing is committed when
    /// the checkout has moved off it, and the push names the branch.
    Commit { thread: ThreadId, message: String, paths: Vec<String>, branch: Option<String>, push: bool, expected: Option<String> },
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
    /// The push hooks of the thread's repository, with their contents and
    /// whether each is approved. Replies [`GitReply::Hooks`].
    Hooks { thread: ThreadId },
    /// Runs `action` in the nested repository `repo` of the thread's
    /// workspace (a path relative to it), for projects holding several
    /// repositories. Its progress is the thread's.
    InRepo { thread: ThreadId, repo: String, action: RepoAction },
    /// The repositories of the thread's workspace: itself when it is one,
    /// and those one or two folders down, each with its branch and changes.
    /// Replies [`GitReply::Repos`].
    Repos { thread: ThreadId },
    /// Creates a repository on a host for the thread's checkout, adds it as
    /// `origin` and pushes the branch to it. Replies `Reply::Text` with the
    /// repository's web address.
    PublishRepo { thread: ThreadId, repo: Box<NewRemoteRepo> },
    /// Opens a pull request for the checkout's branch (pushing it first).
    /// Replies `Reply::PullRequest`.
    PullRequest { thread: ThreadId, title: String, body: String },
    /// How the project's new worktrees are made: the repositories in its
    /// folder (for a folder holding several) and what its checked-in file
    /// says. Replies [`GitReply::ProjectWorktree`].
    ProjectWorktree { project: ProjectId },
}

/// What [`GitCommand::ProjectWorktree`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectWorktreeInfo {
    /// The project folder is a repository itself.
    pub repo: bool,
    /// The repositories one or two folders down (a folder holding several).
    pub repos: Vec<WorkspaceRepo>,
    /// The checked-in commands that make and remove worktrees.
    pub create: Option<String>,
    pub remove: Option<String>,
    pub submodules: Option<crate::prefs::Submodules>,
    /// The checked-in sparse-checkout pattern file.
    pub sparse_file: Option<String>,
    /// Repositories the checked-in file leaves out.
    pub ignored: Vec<String>,
}

impl GitCommand {
    /// The thread the command acts on, if it acts on one.
    pub fn thread(&self) -> Option<ThreadId> {
        match self {
            GitCommand::Branches { thread }
            | GitCommand::Switch { thread, .. }
            | GitCommand::Pull { thread }
            | GitCommand::Sync { thread, .. }
            | GitCommand::Publish { thread, .. }
            | GitCommand::Commit { thread, .. }
            | GitCommand::Status { thread }
            | GitCommand::Progress { thread }
            | GitCommand::FileContext { thread, .. }
            | GitCommand::Hooks { thread }
            | GitCommand::Repos { thread }
            | GitCommand::PublishRepo { thread, .. }
            | GitCommand::PullRequest { thread, .. }
            | GitCommand::InRepo { thread, .. } => Some(*thread),
            GitCommand::Init { .. } | GitCommand::ProjectWorktree { .. } => None,
        }
    }
}

/// What [`GitCommand::InRepo`] does in one repository of a workspace: the
/// thread's own command of the same name, there.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum RepoAction {
    Status,
    Commit { message: String, paths: Vec<String>, branch: Option<String>, push: bool },
    Pull,
    Sync,
    Publish,
    PullRequest { title: String, body: String },
    Hooks,
}

impl RepoAction {
    /// The thread command it stands for.
    pub fn for_thread(self, thread: ThreadId) -> GitCommand {
        match self {
            RepoAction::Status => GitCommand::Status { thread },
            RepoAction::Commit { message, paths, branch, push } => GitCommand::Commit { thread, message, paths, branch, push, expected: None },
            RepoAction::Pull => GitCommand::Pull { thread },
            RepoAction::Sync => GitCommand::Sync { thread, expected: None },
            RepoAction::Publish => GitCommand::Publish { thread, expected: None },
            RepoAction::PullRequest { title, body } => GitCommand::PullRequest { thread, title, body },
            RepoAction::Hooks => GitCommand::Hooks { thread },
        }
    }
}

/// A repository [`GitCommand::PublishRepo`] creates.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct NewRemoteRepo {
    pub host: crate::forge::ForgeKind,
    /// The account or group it goes under; empty is the signed-in user.
    pub owner: String,
    pub name: String,
    pub private: bool,
    /// The remote's address uses SSH instead of HTTPS.
    pub ssh: bool,
    pub description: String,
}

/// A hook of a repository ([`GitCommand::Hooks`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RepoHook {
    pub name: String,
    /// Absolute.
    pub path: String,
    pub contents: String,
    /// BLAKE3 of the file, hex: what an approval pins.
    pub digest: String,
    pub approved: bool,
}

/// One repository of a workspace ([`GitCommand::Repos`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WorkspaceRepo {
    /// Relative to the workspace, `/`-separated; empty for the workspace
    /// itself.
    pub path: String,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Files changed.
    pub changed: u32,
    pub has_remote: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum GitReply {
    Branches(Vec<BranchInfo>),
    Status(Box<GitStatus>),
    Progress(Option<GitProgress>),
    Hooks(Vec<RepoHook>),
    Repos(Vec<WorkspaceRepo>),
    ProjectWorktree(Box<ProjectWorktreeInfo>),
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
            expected: Some("main".into()),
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
