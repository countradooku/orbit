//! Workspaces: what a project is set up with (scripts, run targets, shared
//! files, environment, ports), the live git status of every checkout, and
//! access to the files of a project or a thread's worktree (read, and
//! written back by the file viewer, never outside the root).
//!
//! A project's configuration is its own record ([`ProjectConfig`]), logged
//! as [`crate::Event::ProjectConfigChanged`], so the logged [`crate::Project`]
//! keeps its layout. It can be imported from an `orbit.toml` checked into
//! the repository (see `docs/orbit-toml.md`), or from Conductor, Codex and
//! dev container configuration.

use bitcode::{Decode, Encode};

use crate::ids::*;
use crate::forge::ForgeKind;
use crate::model::{Access, ThreadConfig};
use crate::settings::EnvVar;

mod setup;
pub use setup::*;

/// The longest file [`WorkspaceCommand::ReadFile`] returns as text.
pub const MAX_READ_TEXT: u32 = 8 * 1024 * 1024;
/// The largest image [`WorkspaceCommand::ReadFile`] returns.
pub const MAX_READ_IMAGE: u32 = 16 * 1024 * 1024;
/// Entries one [`WorkspaceCommand::ListDir`] returns at most.
pub const MAX_DIR_ENTRIES: usize = 5_000;
/// The most bytes one [`WorkspaceCommand::ReadBytes`] returns: archives
/// are browsed up to this size, and larger files are read in parts.
pub const MAX_READ_BYTES: u32 = 64 * 1024 * 1024;
/// The longest text [`WorkspaceCommand::SaveFile`] writes.
pub const MAX_WRITE_TEXT: usize = 16 * 1024 * 1024;
/// The name a worktree's setup script runs under, as a [`TargetRun`] beside
/// the project's own targets: its output and exit code show in the thread's
/// terminal dock. No project target may take this name.
pub const SETUP_TARGET: &str = "Worktree setup";

/// How a project is set up, beyond its name, folder, base branch and
/// worktree scripts (which live on [`crate::Project`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectConfig {
    /// One emoji or up to two letters shown for the project; empty draws
    /// the monogram of its name.
    pub icon: String,
    /// The agent, model and options a new thread in this project starts
    /// with; `None` follows the last used.
    pub default_config: Option<ThreadConfig>,
    /// New threads get their own worktree; `None` follows Settings ›
    /// Workspace.
    pub worktree_by_default: Option<bool>,
    /// Added to the environment of the project's scripts, run targets and
    /// worktree terminals.
    pub env: Vec<EnvVar>,
    /// Untracked files copied from the main checkout into every new
    /// worktree (gitignore syntax: `.env*`, `config/local.json`), on top of
    /// the repository's `.worktreeinclude`.
    pub include: Vec<String>,
    /// Ports reserved for each worktree, exported as `PORT` (the first) and
    /// `ORBIT_PORT_BASE`/`ORBIT_PORT_COUNT`; 0 uses Orbit's default (10).
    pub ports: u16,
    /// Commands run on demand: dev servers, tests, linters.
    pub targets: Vec<ProjectTarget>,
    /// Hidden from the sidebar and pickers; its threads and data are kept.
    pub archived: bool,
    /// The files the configuration was last imported from, for display.
    pub imported_from: Vec<String>,
}

impl ProjectConfig {
    /// The configuration with every invariant enforced. Idempotent.
    pub fn sanitized(mut self) -> Self {
        self.icon = self.icon.trim().chars().take(4).collect();
        self.env.retain(|v| crate::settings::is_env_name(v.name.trim()));
        for var in &mut self.env {
            var.name = var.name.trim().to_owned();
        }
        // The last definition of a name wins, as in a shell.
        let mut seen: Vec<String> = Vec::new();
        for ix in (0..self.env.len()).rev() {
            if seen.contains(&self.env[ix].name) {
                self.env.remove(ix);
            } else {
                seen.push(self.env[ix].name.clone());
            }
        }
        self.include = self.include.iter().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty() && !p.starts_with('#')).collect();
        self.include.dedup();
        self.ports = self.ports.min(100);
        self.targets.retain(|t| !t.name.trim().is_empty() && !t.command.trim().is_empty());
        // The setup script's run has a name of its own.
        let mut names: Vec<String> = vec![SETUP_TARGET.to_owned()];
        for target in &mut self.targets {
            target.name = target.name.trim().to_owned();
            target.command = target.command.trim().to_owned();
            target.url = target.url.trim().to_owned();
            // Names are how targets are run and stopped: make them unique.
            let base = target.name.clone();
            let mut n = 2;
            while names.iter().any(|existing| existing.eq_ignore_ascii_case(&target.name)) {
                target.name = format!("{base} {n}");
                n += 1;
            }
            names.push(target.name.clone());
        }
        self
    }

    pub fn target(&self, name: &str) -> Option<&ProjectTarget> {
        self.targets.iter().find(|t| t.name == name)
    }
}

/// A command a project runs on demand in a thread's workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectTarget {
    /// Shown on the Run button and in the palette (`Dev`, `Test`).
    pub name: String,
    /// Run through the user's shell, in the thread's folder.
    pub command: String,
    pub kind: TargetKind,
    /// The address it serves, offered to the preview browser; `$PORT` is
    /// the worktree's first reserved port. Empty: found in its output.
    pub url: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TargetKind {
    /// A long-running server.
    #[default]
    Dev,
    Test,
    Lint,
    Build,
    Other,
}

impl TargetKind {
    pub const ALL: [TargetKind; 5] = [TargetKind::Dev, TargetKind::Test, TargetKind::Lint, TargetKind::Build, TargetKind::Other];

    pub fn label(self) -> &'static str {
        match self {
            TargetKind::Dev => "Dev server",
            TargetKind::Test => "Tests",
            TargetKind::Lint => "Lint",
            TargetKind::Build => "Build",
            TargetKind::Other => "Other",
        }
    }

    /// Guessed from a target's name (`dev`, `test:unit`, `lint`).
    pub fn guess(name: &str) -> Self {
        let name = name.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        if has(&["test", "spec", "e2e"]) {
            TargetKind::Test
        } else if has(&["lint", "check", "clippy", "format", "fmt", "typecheck"]) {
            TargetKind::Lint
        } else if has(&["build", "compile", "bundle"]) {
            TargetKind::Build
        } else if has(&["dev", "serve", "start", "watch", "storybook", "preview", "run"]) {
            TargetKind::Dev
        } else {
            TargetKind::Other
        }
    }
}

/// The folder a workspace command reads: a project's main checkout, or a
/// thread's own workspace (its worktree, else its project's folder).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum WorkspaceRoot {
    Project(ProjectId),
    Thread(ThreadId),
}

/// Where a checkout stands, as the sidebar and the thread header show it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct GitSummary {
    /// The folder is a git checkout.
    pub repo: bool,
    /// The checked-out branch; `None` when HEAD is detached.
    pub branch: Option<String>,
    /// HEAD's commit, abbreviated.
    pub head: Option<String>,
    /// What `ahead` and `behind` count against: the upstream, else the
    /// project's base branch.
    pub compared_to: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Files changed against HEAD (staged, unstaged and untracked).
    pub changed: u32,
    pub additions: u32,
    pub deletions: u32,
    /// Files with unresolved merge conflicts.
    pub conflicts: u32,
}

impl GitSummary {
    pub fn is_clean(&self) -> bool {
        self.changed == 0 && self.conflicts == 0
    }
}

/// A file read by [`WorkspaceCommand::ReadFile`].
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct FileContent {
    /// Relative to the root, `/`-separated.
    pub path: String,
    /// The file's absolute path on the host.
    pub absolute: String,
    /// Bytes on disk.
    pub size: u64,
    pub modified_ms: u64,
    pub body: FileBody,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum FileBody {
    /// UTF-8 text (invalid sequences replaced); `truncated` when only the
    /// first `max_bytes` were read; `not_utf8` when the bytes read held
    /// invalid UTF-8, so `text` shows U+FFFD where the file has other
    /// bytes and saving it back would change them.
    Text { text: String, truncated: bool, not_utf8: bool },
    /// An image the client can draw, whole.
    Image { mime: String, data: Vec<u8> },
    /// Not text and not a known image.
    Binary,
}

/// One entry of a folder, as [`WorkspaceCommand::ListDir`] lists it:
/// `.git` is left out; ignored files are listed and marked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    /// Bytes, for files.
    pub size: u64,
    /// Git (or `.ignore`) ignores it: the tree shows it dimmed and never
    /// opens it on its own.
    pub ignored: bool,
}

/// An instruction file an agent working in the folder reads.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct MemoryFile {
    /// Absolute path on the host.
    pub absolute: String,
    /// Relative to the root when inside it (`CLAUDE.md`, `web/AGENTS.md`),
    /// else the absolute path with the home folder as `~`.
    pub label: String,
    pub scope: MemoryScope,
    pub kind: MemoryKind,
    pub is_dir: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum MemoryScope {
    /// In the folder itself: loaded at start.
    Root,
    /// In a subfolder: loaded when the agent works there.
    Nested,
    /// In a folder above it.
    Parent,
    /// The user's own, for every project.
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum MemoryKind {
    /// `CLAUDE.md`, `CLAUDE.local.md`: Claude Code.
    Claude,
    /// `AGENTS.md`: Codex, OpenCode, Pi and most others.
    Agents,
    /// `.claude/`: settings, commands, agents and skills.
    ClaudeFolder,
}

/// A run target started in a thread's workspace.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TargetRun {
    pub thread: ThreadId,
    pub target: String,
    /// The terminal it runs in; its output arrives as
    /// [`crate::Event::TerminalOutput`].
    pub term: Option<TermId>,
    pub status: TargetStatus,
    /// The address it serves, when the target names one.
    pub url: Option<String>,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TargetStatus {
    Running,
    /// Ended on its own.
    Exited { code: Option<i32> },
    /// Stopped by the user.
    Stopped,
    /// Never started.
    Failed { message: String },
}

impl TargetStatus {
    pub fn is_running(&self) -> bool {
        matches!(self, TargetStatus::Running)
    }

    /// Ended with an error.
    pub fn is_failure(&self) -> bool {
        match self {
            TargetStatus::Exited { code } => code.is_some_and(|c| c != 0),
            TargetStatus::Failed { .. } => true,
            _ => false,
        }
    }
}

/// Workspace commands; see [`crate::Command::Workspace`].
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum WorkspaceCommand {
    /// Reads a file under the root: text up to `max_bytes` (0: up to
    /// [`MAX_READ_TEXT`]), images whole, anything else as binary. Paths
    /// that leave the root are refused. Replies [`WorkspaceReply::File`].
    ReadFile { root: WorkspaceRoot, path: String, max_bytes: u32 },
    /// A folder's entries (`""` is the root), folders first, ignored ones
    /// marked [`DirEntry::ignored`]. Replies [`WorkspaceReply::Dir`].
    ListDir { root: WorkspaceRoot, path: String },
    /// The checkout's status now. Replies [`WorkspaceReply::Status`].
    Status { root: WorkspaceRoot },
    /// The instruction files that apply to the folder. Replies
    /// [`WorkspaceReply::Memory`].
    MemoryFiles { root: WorkspaceRoot },
    /// Replaces a project's configuration (sanitized), broadcast as
    /// [`crate::Event::ProjectConfigChanged`].
    SetConfig { project: ProjectId, config: Box<ProjectConfig> },
    /// Reads `orbit.toml` and other tools' configuration from the project's
    /// folder without applying it. Replies [`WorkspaceReply::Imported`].
    Import { project: ProjectId },
    /// Starts a run target in the thread's workspace, restarting it if it
    /// runs. Replies [`WorkspaceReply::Run`].
    Run { thread: ThreadId, target: String, cols: u16, rows: u16 },
    /// Stops a running target. Stopping [`SETUP_TARGET`] while the thread
    /// waits for it skips the rest of the setup: queued messages go out.
    Stop { thread: ThreadId, target: String },
    /// The worktrees threads work in (a project's, or every project's):
    /// their branch, the threads in each, latest activity and uncommitted
    /// changes. Replies [`WorkspaceReply::Worktrees`].
    Worktrees { project: Option<ProjectId> },
    /// A thread whose worktree is being made, or failed to be made, works in
    /// the project's own checkout instead; a worktree made meanwhile is
    /// removed. Queued messages go out.
    WorkLocally { thread: ThreadId },
    /// Repositories Claude Code, Codex and Pi worked in during the last
    /// month, read from their session history (never changed), that are not
    /// projects yet. Replies [`WorkspaceReply::Repos`].
    FindRepos,
    /// Runs `command` once in the project's folder, through the user's
    /// shell with the project's environment and a free `PORT`: the script
    /// editor's Test. A command still running after [`TRY_SECONDS`] (a dev
    /// server) is stopped, and what it printed so far comes back. Replies
    /// [`WorkspaceReply::Tried`].
    TryCommand { project: ProjectId, command: String },
    /// Finds `query` in the text of the root's files (gitignore-aware,
    /// binary and very large files skipped): literal, case-insensitive
    /// unless the query has a capital letter. At most `limit` matching
    /// lines. Replies [`WorkspaceReply::Contents`].
    SearchContents { root: WorkspaceRoot, query: String, limit: u32 },
    /// Sets the access level new threads in the project start with (`None`:
    /// Settings › Agents' default). Never [`Access::Full`]: it is lowered to
    /// auto-edit, as the global default is. Kept by the engine beside the
    /// logged [`ProjectConfig`], and broadcast as
    /// [`crate::Event::ProjectAccess`].
    SetAccess { project: ProjectId, access: Option<Access> },
    /// Makes the folder `name` in `parent`, runs `git init` in it and adds
    /// it as a project. Refused when the name is not a plain folder name
    /// (see [`new_project_name_error`]) or the folder exists and is not
    /// empty. Replies [`crate::Reply::Project`].
    NewProject { parent: String, name: String },
    /// Bytes a worktree a thread works in (or one Orbit made and kept)
    /// takes on disk, files only, links not followed. Refused for any other
    /// folder. Replies [`WorkspaceReply::Size`].
    WorktreeSize { path: String },
    /// The folders a typed path could go on to: `input` up to its last
    /// separator is the folder listed (`~` is the home folder; a relative
    /// path is read from `project`'s folder, else the home folder), and
    /// what follows filters its subfolders by prefix, case-insensitively.
    /// Hidden folders show only when the typed name starts with a dot.
    /// Replies [`WorkspaceReply::Paths`].
    CompletePath { input: String, project: Option<ProjectId> },
    /// Clones `source` (an address, `host/owner/name` or `owner/name`, see
    /// [`clone_source`], or a repository folder on the host) into
    /// `parent`/`name` (`name` empty: the repository's name) and adds it as
    /// a project; a remote is tried over SSH, then HTTPS. `files` (ignored
    /// files from another machine's checkout) are written into it after
    /// the clone. Replies [`WorkspaceReply::CloneStarted`] at once;
    /// progress, the result and a stall (no progress for
    /// [`CLONE_STALL_SECONDS`]) go out as [`crate::Event::CloneProgress`].
    /// A failed or cancelled clone leaves no folder behind.
    Clone { source: String, parent: String, name: String, files: Vec<CopiedFile> },
    /// Stops a running clone and removes what it wrote.
    CancelClone { clone: u64 },
    /// Writes a text file the user asked to save (a plan as Markdown) at
    /// `path` under the root, making its folders. Refused when the path
    /// leaves the root, or names an existing file and `overwrite` is off.
    /// Replies [`WorkspaceReply::Saved`].
    WriteFile { root: WorkspaceRoot, path: String, contents: String, overwrite: bool },
    /// Replaces a project's host-kept settings (grouping override, icon,
    /// tracked folders, auto-pull and the other inheritable values),
    /// sanitized, and rescans it. Broadcast as
    /// [`crate::Event::ProjectSetup`].
    SetSetup { project: ProjectId, settings: Box<ProjectSettings> },
    /// Replaces the environment's (this host's) project defaults, the layer
    /// between a project's own value and its checked-in file. Broadcast as
    /// [`crate::Event::ProjectDefaults`].
    SetDefaults { defaults: Box<ProjectDefaults> },
    /// Reads the project's folder again now: its repository identity, the
    /// repositories inside it, its tracked folders, its checked-in file and
    /// its icon. Normally a change on disk does this on its own.
    Rescan { project: ProjectId },
    /// Creates a repository on `forge` through the user's own `gh` or
    /// `glab` (`name` may be `owner/name`), private unless `public`, then
    /// clones it into `parent` and adds it. Replies [`crate::Reply::Project`].
    CreateRepo { forge: ForgeKind, name: String, public: bool, parent: String },
    /// The user's repositories on `forge` (through `gh` or `glab`), newest
    /// first, matching `query`. Replies [`WorkspaceReply::RemoteRepos`].
    RemoteRepos { forge: ForgeKind, query: String },
    /// Ignored files of the project's checkout worth copying to another
    /// machine (`.env` and friends): at most [`MAX_COPIED_FILES`], each at
    /// most [`MAX_COPIED_FILE`] bytes. Replies [`WorkspaceReply::IgnoredFiles`].
    IgnoredFiles { project: ProjectId },
    /// Conversations other agents (Claude Code, Codex, Pi) had in the last
    /// month, and T3 Code's own threads (from `t3_database`, else its
    /// default `statev2.sqlite`), read only. Replies
    /// [`WorkspaceReply::Sessions`].
    FindSessions { t3_database: Option<String> },
    /// Imports picked conversations as threads, adding their repositories
    /// as projects when they are not yet. Each thread keeps the agent's own
    /// session, which its first turn forks (the original is never written
    /// to). Replies [`WorkspaceReply::ImportedThreads`].
    ImportSessions { sessions: Vec<FoundSession> },
    /// Up to `max_bytes` (at most [`MAX_READ_BYTES`]) of a file under the
    /// root from `offset`, as they are: what previews of archives,
    /// documents, fonts and audio read, and how a large text file is read
    /// whole, in parts. `max_bytes` 0 only answers the size and the time it
    /// was changed. Replies [`WorkspaceReply::Bytes`].
    ReadBytes { root: WorkspaceRoot, path: String, offset: u64, max_bytes: u32 },
    /// Writes `text` over an existing file under the root (the file
    /// viewer's Save). With `expected_modified_ms`, refused when the file
    /// changed on disk since it was read at that time, so an agent's edit is
    /// never lost under the reader's; the error starts with
    /// [`CHANGED_ON_DISK`]. Replies [`WorkspaceReply::FileSaved`].
    SaveFile { root: WorkspaceRoot, path: String, text: String, expected_modified_ms: Option<u64> },
}

/// A clone that printed nothing new for this long is reported stalled.
pub const CLONE_STALL_SECONDS: u64 = 20;

/// What [`WorkspaceCommand::Clone`] gives git, and the folder name the
/// repository lands in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneSource {
    pub url: String,
    pub name: String,
}

/// Reads what the user typed as something git can clone: a full address
/// (`https://`, `ssh://`, `git@host:owner/name`, `file://`) as it is,
/// `host.tld/owner/name` over HTTPS, and `owner/name` as a GitHub
/// repository. `None` when it is none of these.
pub fn clone_source(input: &str) -> Option<CloneSource> {
    let input = input.trim().trim_end_matches('/');
    if input.is_empty() || input.chars().any(char::is_whitespace) {
        return None;
    }
    let name_of = |path: &str| -> Option<String> {
        let last = path.trim_end_matches('/').rsplit(['/', ':']).next()?;
        let name = last.strip_suffix(".git").unwrap_or(last);
        (!name.is_empty() && new_project_name_error(name).is_none() && name != "." && name != "..").then(|| name.to_owned())
    };
    let full = ["https://", "http://", "ssh://", "git://", "file://"].iter().any(|s| input.starts_with(s));
    let scp = !full && input.contains('@') && input.contains(':') && !input.contains("://");
    if full || scp {
        let name = name_of(input)?;
        return Some(CloneSource { url: input.to_owned(), name });
    }
    let parts: Vec<&str> = input.split('/').collect();
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    match parts.as_slice() {
        [owner, repo] if plain(owner) && plain(repo) && !owner.starts_with('.') => {
            let repo = repo.strip_suffix(".git").unwrap_or(repo);
            Some(CloneSource { url: format!("https://github.com/{owner}/{repo}.git"), name: name_of(repo)? })
        }
        [host, rest @ ..] if host.contains('.') && rest.len() >= 2 && rest.iter().all(|p| plain(p)) => {
            let path = rest.join("/");
            let path = path.strip_suffix(".git").unwrap_or(&path);
            Some(CloneSource { url: format!("https://{host}/{path}.git"), name: name_of(path)? })
        }
        _ => None,
    }
}

/// A clone's state ([`crate::Event::CloneProgress`]).
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct CloneState {
    pub id: u64,
    /// The address being cloned.
    pub url: String,
    /// Where it goes (absolute).
    pub folder: String,
    pub phase: ClonePhase,
    /// What git says it is doing (`Receiving objects`).
    pub stage: String,
    /// How far the current stage is, when git says.
    pub percent: Option<u8>,
    /// Nothing new for [`CLONE_STALL_SECONDS`]; cleared by the next
    /// progress.
    pub stalled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ClonePhase {
    Running,
    /// Cloned and added as this project.
    Done(ProjectId),
    Failed(String),
    Cancelled,
}

impl ClonePhase {
    pub fn is_over(&self) -> bool {
        !matches!(self, ClonePhase::Running)
    }
}

/// Folders a typed path can go on to ([`WorkspaceCommand::CompletePath`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PathCompletion {
    /// The folder listed, absolute; empty when it doesn't exist.
    pub folder: String,
    /// The typed path itself, made absolute, when it is a folder.
    pub exact: Option<String>,
    /// Subfolders matching the typed name, sorted by name.
    pub folders: Vec<PathSuggestion>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PathSuggestion {
    pub name: String,
    /// Absolute.
    pub path: String,
    /// It holds a `.git`: a repository's root.
    pub repo: bool,
}

/// At most this many ignored files go to another machine with a project.
pub const MAX_COPIED_FILES: usize = 200;
/// Ignored files larger than this stay behind.
pub const MAX_COPIED_FILE: u64 = 1024 * 1024;
/// Extra folders a project tracks, at most.
pub const MAX_TRACKED_FOLDERS: usize = 128;
/// Messages of an imported conversation copied into its thread (the rest
/// stay in the agent's own files, which the forked session reads).
pub const IMPORTED_MESSAGES: usize = 200;

/// How a refused [`WorkspaceCommand::SaveFile`]'s error starts when the
/// file changed on disk since it was read.
pub const CHANGED_ON_DISK: &str = "Changed on disk";

/// Why `name` can’t be a new project’s folder, if it can’t: what
/// [`WorkspaceCommand::NewProject`] refuses, for the dialog to say first.
pub fn new_project_name_error(name: &str) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Some("Give the project a name.");
    }
    if name == "." || name == ".." {
        return Some("That name is taken by the folder itself.");
    }
    if name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()) {
        return Some("A folder name can’t contain / \\ : * ? \" < > or |.");
    }
    if name.len() > 255 {
        return Some("That name is too long for a folder.");
    }
    None
}

/// The agent, model, options, mode and access a new thread starts with:
/// the project's own agent ([`ProjectConfig::default_config`]) else
/// `last_used` (the host's default model for new threads, else the last
/// used), with the project's access level else `default_access`, never
/// [`Access::Full`]. Every place that starts a thread for the user (Home,
/// the palette, issues and pull requests, chat bots) uses it.
pub fn new_thread_config(
    last_used: &ThreadConfig,
    project: Option<&ProjectConfig>,
    project_access: Option<Access>,
    default_access: Access,
) -> ThreadConfig {
    let mut config = project.and_then(|p| p.default_config.clone()).unwrap_or_else(|| last_used.clone());
    config.access = project_access.unwrap_or(default_access).for_new_thread();
    config
}

/// Whether a new thread starts on its own worktree: the project's choice
/// ([`ProjectConfig::worktree_by_default`]) else `default` (Settings ›
/// Workspace). Never without a project.
pub fn new_thread_on_worktree(project: Option<&ProjectConfig>, has_project: bool, default: bool) -> bool {
    has_project && project.and_then(|p| p.worktree_by_default).unwrap_or(default)
}

/// Lines of a workspace's files that contain a query
/// ([`WorkspaceCommand::SearchContents`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ContentResults {
    /// In walk order: files by path, lines in order within a file.
    pub matches: Vec<ContentMatch>,
    /// The limit cut the search short: more lines match.
    pub truncated: bool,
    /// Files read.
    pub files: u32,
}

/// One matching line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ContentMatch {
    /// Relative to the root, with `/` separators.
    pub path: String,
    /// 1-based.
    pub line: u32,
    /// The line, cut around the first match when it is long (an ellipsis
    /// marks a cut), without its line break.
    pub text: String,
    /// Byte ranges of the matches in `text`.
    pub ranges: Vec<(u32, u32)>,
}

/// How long [`WorkspaceCommand::TryCommand`] lets a command run.
pub const TRY_SECONDS: u64 = 8;

/// What a [`WorkspaceCommand::TryCommand`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TriedCommand {
    /// Its exit code; `None` when it still ran (and was stopped) or a
    /// signal ended it.
    pub code: Option<i32>,
    /// It still ran after [`TRY_SECONDS`] and was stopped.
    pub still_running: bool,
    /// The end of what it printed (both streams, escapes removed).
    pub output: String,
    pub ms: u64,
}

/// Where a new thread works; see [`crate::Command::CreateThreadAt`].
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ThreadPlace {
    /// The project's own checkout.
    Checkout,
    /// A new worktree on a new branch that starts from `base` (`None`: the
    /// project's base branch).
    NewWorktree { base: Option<String> },
    /// A worktree another thread of the project works in, shared with it.
    Worktree { path: String },
}

/// A worktree threads work in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WorktreeEntry {
    pub project: Option<ProjectId>,
    /// Absolute path.
    pub path: String,
    pub branch: Option<String>,
    /// The threads working in it, most recently active first; empty when
    /// its thread was deleted and the worktree kept.
    pub threads: Vec<ThreadId>,
    /// Latest activity of its threads (Unix ms).
    pub active_ms: u64,
    /// Files with uncommitted changes; `None` when it couldn't be read.
    pub changed: Option<u32>,
    /// The folder is on disk (a removed one comes back on the next turn).
    pub exists: bool,
}

/// A repository an agent worked in, found in its session history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct FoundRepo {
    /// The repository's root folder.
    pub path: String,
    pub name: String,
    /// Which agents worked there.
    pub agents: Vec<crate::model::ProviderKind>,
    /// Sessions found there.
    pub sessions: u32,
    /// The newest session's last write (Unix ms).
    pub last_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum WorkspaceReply {
    File(Box<FileContent>),
    Dir(Vec<DirEntry>),
    Status(Box<GitSummary>),
    Memory(Vec<MemoryFile>),
    /// What the repository's files configure, merged over the project's
    /// record (name, base branch, scripts) and configuration; `sources`
    /// names the files that contributed.
    Imported { project: Box<crate::model::Project>, config: Box<ProjectConfig>, sources: Vec<String> },
    Run(Box<TargetRun>),
    Worktrees(Vec<WorktreeEntry>),
    /// Newest first.
    Repos(Vec<FoundRepo>),
    Tried(Box<TriedCommand>),
    Contents(Box<ContentResults>),
    /// Bytes on disk ([`WorkspaceCommand::WorktreeSize`]).
    Size(u64),
    Paths(Box<PathCompletion>),
    /// The clone's id, for its progress events and Cancel.
    CloneStarted(u64),
    /// The absolute path a file was saved to.
    Saved { path: String },
    RemoteRepos(Vec<RemoteRepo>),
    IgnoredFiles(Vec<CopiedFile>),
    /// Newest first.
    Sessions(Vec<FoundSession>),
    /// The threads made, in the order the sessions were given.
    ImportedThreads(Vec<ThreadId>),
    /// Bytes of a file ([`WorkspaceCommand::ReadBytes`]): `data` starts at
    /// the offset asked for; `size` is the whole file's.
    Bytes { data: Vec<u8>, size: u64, modified_ms: u64 },
    /// A file written ([`WorkspaceCommand::SaveFile`]), as it is now.
    FileSaved { size: u64, modified_ms: u64 },
}

/// Replaces `$PORT` / `${PORT}` in a target's address with the worktree's
/// port; an address without a port variable is returned as it is.
pub fn expand_port(url: &str, port: Option<u16>) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    if !url.contains("$PORT") && !url.contains("${PORT}") {
        return Some(url.to_owned());
    }
    let port = port?.to_string();
    Some(url.replace("${PORT}", &port).replace("$PORT", &port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};
    use crate::model::{Mode, ProviderKind};

    #[test]
    fn a_new_thread_takes_the_projects_agent_and_access_but_never_full() {
        let last = ThreadConfig { model: "last".into(), access: Access::Full, ..Default::default() };
        // No project: the last used agent, at the default access.
        let plain = new_thread_config(&last, None, None, Access::Ask);
        assert_eq!((plain.model.as_str(), plain.access), ("last", Access::Ask));
        // The project's own agent, model and mode; its access level wins.
        let own = ThreadConfig { provider: ProviderKind::Codex, model: "own".into(), mode: Mode::Plan, access: Access::Readonly, ..Default::default() };
        let project = ProjectConfig { default_config: Some(own), ..Default::default() };
        let config = new_thread_config(&last, Some(&project), Some(Access::AutoEdit), Access::Ask);
        assert_eq!((config.provider, config.model.as_str(), config.mode, config.access), (ProviderKind::Codex, "own", Mode::Plan, Access::AutoEdit));
        // Without a level of its own the project follows the default.
        assert_eq!(new_thread_config(&last, Some(&project), None, Access::Readonly).access, Access::Readonly);
        // Full is lowered wherever it comes from.
        assert_eq!(new_thread_config(&last, None, Some(Access::Full), Access::Ask).access, Access::AutoEdit);
        assert_eq!(new_thread_config(&last, None, None, Access::Full).access, Access::AutoEdit);
    }

    #[test]
    fn a_new_thread_starts_on_a_worktree_as_its_project_says() {
        let always = ProjectConfig { worktree_by_default: Some(true), ..Default::default() };
        let never = ProjectConfig { worktree_by_default: Some(false), ..Default::default() };
        assert!(new_thread_on_worktree(Some(&always), true, false));
        assert!(!new_thread_on_worktree(Some(&never), true, true));
        assert!(new_thread_on_worktree(Some(&ProjectConfig::default()), true, true), "follows the setting");
        assert!(!new_thread_on_worktree(None, false, true), "no project, no worktree");
    }

    #[test]
    fn new_project_names_are_plain_folder_names() {
        assert_eq!(new_project_name_error("orbit-site"), None);
        assert_eq!(new_project_name_error("My App"), None);
        for bad in ["", "  ", ".", "..", "a/b", "a\\b", "what?", "x:y"] {
            assert!(new_project_name_error(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn sanitizing_keeps_names_unique_and_drops_empty_targets() {
        let config = ProjectConfig {
            icon: "  🚀🚀🚀🚀🚀 ".into(),
            env: vec![EnvVar::new(" A ", "1"), EnvVar::new("A", "2"), EnvVar::new("1BAD", "x")],
            include: vec![" .env ".into(), "".into(), "# comment".into()],
            targets: vec![
                ProjectTarget { name: "Dev".into(), command: "npm run dev".into(), ..Default::default() },
                ProjectTarget { name: "dev".into(), command: "vite".into(), ..Default::default() },
                ProjectTarget { name: "Empty".into(), command: "  ".into(), ..Default::default() },
            ],
            ports: 1000,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(config.icon.chars().count(), 4);
        assert_eq!(config.env, vec![EnvVar::new("A", "2")]);
        assert_eq!(config.include, vec![".env".to_owned()]);
        let names: Vec<&str> = config.targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["Dev", "dev 2"]);
        assert_eq!(config.ports, 100);
        assert_eq!(config.clone().sanitized(), config);
        // The setup script's run keeps its name to itself.
        let taken = ProjectConfig {
            targets: vec![ProjectTarget { name: SETUP_TARGET.into(), command: "make".into(), ..Default::default() }],
            ..Default::default()
        }
        .sanitized();
        assert_eq!(taken.targets[0].name, format!("{SETUP_TARGET} 2"));
    }

    #[test]
    fn clone_sources_read_addresses_hosts_and_owner_name() {
        let source = |s: &str| clone_source(s).map(|c| (c.url, c.name));
        let pair = |u: &str, n: &str| Some((u.to_owned(), n.to_owned()));
        assert_eq!(source("https://github.com/pingdotgg/t3code.git"), pair("https://github.com/pingdotgg/t3code.git", "t3code"));
        assert_eq!(source(" https://gitlab.com/a/b/ "), pair("https://gitlab.com/a/b", "b"));
        assert_eq!(source("git@github.com:me/dotfiles.git"), pair("git@github.com:me/dotfiles.git", "dotfiles"));
        assert_eq!(source("ssh://git@host:2222/srv/repo.git"), pair("ssh://git@host:2222/srv/repo.git", "repo"));
        assert_eq!(source("file:///tmp/fixtures/app"), pair("file:///tmp/fixtures/app", "app"));
        assert_eq!(source("rust-lang/rust"), pair("https://github.com/rust-lang/rust.git", "rust"));
        assert_eq!(source("me/site.git"), pair("https://github.com/me/site.git", "site"));
        assert_eq!(source("codeberg.org/forgejo/forgejo"), pair("https://codeberg.org/forgejo/forgejo.git", "forgejo"));
        assert_eq!(source("gitlab.com/group/sub/proj"), pair("https://gitlab.com/group/sub/proj.git", "proj"));
        for bad in ["", "just-a-name", "a b/c", "../x", "/abs/path", "https://"] {
            assert_eq!(source(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn kinds_are_guessed_from_names() {
        assert_eq!(TargetKind::guess("dev"), TargetKind::Dev);
        assert_eq!(TargetKind::guess("test:unit"), TargetKind::Test);
        assert_eq!(TargetKind::guess("lint"), TargetKind::Lint);
        assert_eq!(TargetKind::guess("typecheck"), TargetKind::Lint);
        assert_eq!(TargetKind::guess("build"), TargetKind::Build);
        assert_eq!(TargetKind::guess("release-notes"), TargetKind::Other);
    }

    #[test]
    fn ports_expand_in_addresses() {
        assert_eq!(expand_port("http://localhost:$PORT", Some(41000)).as_deref(), Some("http://localhost:41000"));
        assert_eq!(expand_port("http://localhost:${PORT}/app", Some(5)).as_deref(), Some("http://localhost:5/app"));
        assert_eq!(expand_port("http://localhost:3000", None).as_deref(), Some("http://localhost:3000"));
        assert_eq!(expand_port("http://localhost:$PORT", None), None);
        assert_eq!(expand_port("  ", Some(1)), None);
    }

    #[test]
    fn workspace_messages_round_trip() {
        let command = crate::Command::Workspace(WorkspaceCommand::ReadFile {
            root: WorkspaceRoot::Thread(ThreadId(9)),
            path: "src/main.rs".into(),
            max_bytes: 0,
        });
        assert_eq!(decode::<crate::Command>(&encode(&command)).unwrap(), command);
        for command in [
            WorkspaceCommand::ReadBytes { root: WorkspaceRoot::Thread(ThreadId(9)), path: "a.zip".into(), offset: 4, max_bytes: 9 },
            WorkspaceCommand::SaveFile {
                root: WorkspaceRoot::Project(ProjectId(2)),
                path: "src/lib.rs".into(),
                text: "pub fn a() {}\n".into(),
                expected_modified_ms: Some(7),
            },
        ] {
            let command = crate::Command::Workspace(command);
            assert_eq!(decode::<crate::Command>(&encode(&command)).unwrap(), command);
        }
        for reply in [
            WorkspaceReply::Bytes { data: vec![1, 2, 3], size: 10, modified_ms: 5 },
            WorkspaceReply::FileSaved { size: 3, modified_ms: 6 },
            WorkspaceReply::Dir(vec![DirEntry { name: "node_modules".into(), is_dir: true, size: 0, ignored: true }]),
        ] {
            let reply = crate::Reply::Workspace(reply);
            assert_eq!(decode::<crate::Reply>(&encode(&reply)).unwrap(), reply);
        }
        let event = crate::Event::ProjectConfigChanged {
            project: ProjectId(3),
            config: Box::new(ProjectConfig {
                icon: "🛰".into(),
                targets: vec![ProjectTarget { name: "Dev".into(), command: "npm run dev".into(), kind: TargetKind::Dev, url: "http://localhost:$PORT".into() }],
                ..Default::default()
            }),
        };
        assert!(event.is_durable());
        assert_eq!(decode::<crate::Event>(&encode(&event)).unwrap(), event);
        let status = crate::Event::GitStatus {
            root: WorkspaceRoot::Project(ProjectId(3)),
            status: Box::new(GitSummary { repo: true, branch: Some("main".into()), changed: 2, ..Default::default() }),
        };
        assert!(!status.is_durable());
        assert_eq!(decode::<crate::Event>(&encode(&status)).unwrap(), status);
    }
}
