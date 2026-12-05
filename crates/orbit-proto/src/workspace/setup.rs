//! Project setup beyond the logged [`ProjectConfig`]: how checkouts of one
//! repository group, values that inherit (project, environment, checked-in
//! file, default), icons, the repositories and folders a project covers,
//! and the types of cloning and importing.
//!
//! A project's [`ProjectSettings`] and the environment's
//! [`ProjectDefaults`] are kept by the host beside the event log (whose
//! layout stays as it is); what the engine reads from the folder is a
//! [`ProjectScan`]. Both go out as [`crate::Event::ProjectSetup`] and in
//! the snapshot.

use bitcode::{Decode, Encode};

use super::{MAX_TRACKED_FOLDERS, ProjectConfig, ProjectTarget};
use crate::model::ProviderKind;

/// How the sidebar folds a project's checkouts together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ProjectGrouping {
    /// Every checkout of one repository (clones, worktrees) is one project.
    #[default]
    Repository,
    /// As `Repository`, but a project in a subfolder of the repository
    /// stays apart from the repository's root.
    RepositoryPath,
    /// Every folder is its own project.
    Separate,
}

impl ProjectGrouping {
    pub const ALL: [ProjectGrouping; 3] = [ProjectGrouping::Repository, ProjectGrouping::RepositoryPath, ProjectGrouping::Separate];

    pub fn label(self) -> &'static str {
        match self {
            ProjectGrouping::Repository => "By repository",
            ProjectGrouping::RepositoryPath => "By repository and folder",
            ProjectGrouping::Separate => "Each folder apart",
        }
    }
}

/// Where a new thread works.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum WorkspaceMode {
    /// The project's own checkout.
    Local,
    /// A worktree and branch of its own.
    Worktree,
}

impl WorkspaceMode {
    pub const ALL: [WorkspaceMode; 2] = [WorkspaceMode::Local, WorkspaceMode::Worktree];

    pub fn label(self) -> &'static str {
        match self {
            WorkspaceMode::Local => "Project folder",
            WorkspaceMode::Worktree => "New worktree",
        }
    }

    pub fn of(worktree: bool) -> Self {
        if worktree { WorkspaceMode::Worktree } else { WorkspaceMode::Local }
    }
}

// `Submodules` (which submodules a new worktree checks out) lives in
// `prefs.rs`, shared with the per-project worktree overrides.
pub use crate::prefs::Submodules;

/// A project's chosen icon, beyond the emoji or letters of
/// [`ProjectConfig::icon`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ProjectIcon {
    /// The monogram of its name, even where an icon was found.
    Monogram,
    /// A Lucide icon by its kebab-case name (`rocket`, `shopping-cart`).
    Lucide(String),
    /// An image file on the host (absolute, or relative to the project).
    Image(String),
}

/// Which layer a project's value comes from, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum SettingLayer {
    /// The project's own override.
    Project,
    /// The environment's (host's) setting for every project.
    Environment,
    /// The file checked into the repository.
    File,
    /// Orbit's default.
    Default,
}

impl SettingLayer {
    pub fn label(self) -> &'static str {
        match self {
            SettingLayer::Project => "Set for this project",
            SettingLayer::Environment => "From this machine’s defaults",
            SettingLayer::File => "From the checked-in file",
            SettingLayer::Default => "Orbit’s default",
        }
    }
}

/// A value and the layer it won from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved<T> {
    pub value: T,
    pub layer: SettingLayer,
}

/// The first value set among the project's own, the environment's and the
/// checked-in file's, else `default`: T3 Code's inheritance order.
pub fn resolve<T>(project: Option<T>, environment: Option<T>, file: Option<T>, default: T) -> Resolved<T> {
    match (project, environment, file) {
        (Some(value), _, _) => Resolved { value, layer: SettingLayer::Project },
        (None, Some(value), _) => Resolved { value, layer: SettingLayer::Environment },
        (None, None, Some(value)) => Resolved { value, layer: SettingLayer::File },
        (None, None, None) => Resolved { value: default, layer: SettingLayer::Default },
    }
}

/// A project's settings kept on its host, beside the logged
/// [`ProjectConfig`]. `None` inherits from the next layer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectSettings {
    /// How this checkout groups with others of its repository.
    pub grouping: Option<ProjectGrouping>,
    pub submodules: Option<Submodules>,
    /// Fast-forward the default branch when it is clean and has no local
    /// commits, after a fetch brought new ones.
    pub auto_pull: Option<bool>,
    /// New worktrees start from the remote's branch (`origin/main`), not
    /// the local one.
    pub start_from_origin: Option<bool>,
    /// Overrides the emoji or letters and anything found in the folder.
    pub icon: Option<ProjectIcon>,
    /// Extra folders (absolute paths on the host) the project covers,
    /// anywhere on disk: at most [`MAX_TRACKED_FOLDERS`].
    pub tracked_folders: Vec<String>,
}

impl ProjectSettings {
    /// The settings with every invariant enforced. Idempotent.
    pub fn sanitized(mut self) -> Self {
        let mut seen: Vec<String> = Vec::new();
        for folder in std::mem::take(&mut self.tracked_folders) {
            let trimmed = folder.trim();
            // A volume root keeps its separator.
            let folder = if trimmed.len() > 1 { trimmed.trim_end_matches(['/', '\\']).trim_end() } else { trimmed };
            if !folder.is_empty() && !seen.iter().any(|f| f == folder) && seen.len() < MAX_TRACKED_FOLDERS {
                seen.push(folder.to_owned());
            }
        }
        self.tracked_folders = seen;
        self.icon = match self.icon {
            Some(ProjectIcon::Lucide(name)) if name.trim().is_empty() => None,
            Some(ProjectIcon::Image(path)) if path.trim().is_empty() => None,
            Some(ProjectIcon::Lucide(name)) => Some(ProjectIcon::Lucide(name.trim().to_ascii_lowercase())),
            Some(ProjectIcon::Image(path)) => Some(ProjectIcon::Image(path.trim().to_owned())),
            other => other,
        };
        self
    }
}

/// The environment's (this host's) defaults for its projects, and how new
/// projects are made. `None` inherits from the checked-in file, then
/// Orbit's default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectDefaults {
    pub grouping: Option<ProjectGrouping>,
    pub workspace_mode: Option<WorkspaceMode>,
    pub submodules: Option<Submodules>,
    pub auto_pull: Option<bool>,
    pub start_from_origin: Option<bool>,
    /// Where new and cloned projects go (`~` is the home folder); empty:
    /// [`ProjectDefaults::BASE_DIRECTORY`].
    pub base_directory: String,
    /// Clones go to `base/host/owner/name`, as `ghq` lays them out.
    pub ghq_layout: bool,
}

impl ProjectDefaults {
    /// Where new projects go when nothing is set.
    pub const BASE_DIRECTORY: &'static str = "~/Code";

    pub fn base_directory(&self) -> &str {
        let base = self.base_directory.trim();
        if base.is_empty() { Self::BASE_DIRECTORY } else { base }
    }

    pub fn sanitized(mut self) -> Self {
        self.base_directory = self.base_directory.trim().to_owned();
        self
    }

    /// The folder a clone of `source` goes in under the base directory:
    /// `host/owner` with the ghq layout, else the base itself.
    pub fn clone_parent(&self, source: &str) -> String {
        let base = self.base_directory().trim_end_matches(['/', '\\']).to_owned();
        if !self.ghq_layout {
            return base;
        }
        match parse_remote(source) {
            Some(remote) if !remote.owner.is_empty() => format!("{base}/{}/{}", remote.host, remote.owner),
            Some(remote) => format!("{base}/{}", remote.host),
            None => base,
        }
    }
}

/// A remote repository's address taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteAddress {
    /// `github.com`.
    pub host: String,
    /// Everything between the host and the name (`owner`, `group/sub`).
    pub owner: String,
    /// The repository's name, without `.git`.
    pub name: String,
}

impl RemoteAddress {
    /// `host/owner/name`, lowercased: the same for every way of writing
    /// the address (SSH, HTTPS, with or without `.git`).
    pub fn key(&self) -> String {
        let mut key = self.host.clone();
        if !self.owner.is_empty() {
            key.push('/');
            key.push_str(&self.owner);
        }
        key.push('/');
        key.push_str(&self.name);
        key.to_ascii_lowercase()
    }
}

/// Takes apart `https://host/owner/name(.git)`, `ssh://git@host/owner/name`,
/// `git@host:owner/name.git` and the `owner/name` shorthand (GitHub).
/// `None` for a local path or anything else.
pub fn parse_remote(source: &str) -> Option<RemoteAddress> {
    let source = source.trim().trim_end_matches('/');
    if source.is_empty() {
        return None;
    }
    let (host, path) = if let Some((_, rest)) = source.split_once("://") {
        let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
        let (host, path) = rest.split_once('/')?;
        // A port is not part of the identity.
        (host.split(':').next().unwrap_or(host), path)
    } else if let Some((user_host, path)) = source.split_once(':').filter(|(h, _)| h.contains('@') || (h.contains('.') && !h.contains('/'))) {
        // scp-like `git@host:owner/name`; a Windows drive (`C:`) has no dot.
        // A host that starts with `-` would be read by ssh as an option.
        let host = user_host.rsplit_once('@').map_or(user_host, |(_, h)| h);
        if host.starts_with('-') {
            return None;
        }
        (host, path)
    } else if !source.starts_with(['/', '.', '~', '\\']) && source.matches('/').count() == 1 && !source.contains(['\\', ' ', ':']) {
        ("github.com", source)
    } else {
        return None;
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.rsplit_once('/').unwrap_or(("", path));
    if host.is_empty() || name.is_empty() {
        return None;
    }
    Some(RemoteAddress { host: host.to_ascii_lowercase(), owner: owner.to_owned(), name: name.to_owned() })
}

/// Which repository a checkout belongs to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RepoIdentity {
    /// The same for every clone and worktree of the repository: its
    /// remote's host and path (`github.com/owner/name`), else its shared
    /// git folder.
    pub key: String,
    /// The `origin` remote (else the first one), as configured.
    pub remote: Option<String>,
    /// The checkout's top folder.
    pub root: String,
    /// `owner/name`, else the folder's name.
    pub name: String,
    /// The checkout is a linked worktree, not the repository's main one.
    pub worktree: bool,
}

/// What a repository or tracked folder is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum RepositoryState {
    Git,
    Folder,
    Missing,
}

impl RepositoryState {
    pub fn label(self) -> &'static str {
        match self {
            RepositoryState::Git => "Git repository",
            RepositoryState::Folder => "Folder",
            RepositoryState::Missing => "Missing",
        }
    }
}

/// A repository inside a project, or a folder it tracks.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RepositoryEntry {
    /// Absolute path on the host.
    pub path: String,
    /// Relative to the project when inside it, else the path with `~`.
    pub label: String,
    pub state: RepositoryState,
    /// Added by hand ([`ProjectSettings::tracked_folders`]), not found.
    pub tracked: bool,
}

/// Commands that make and remove a thread's folder instead of `git
/// worktree` (a checked-in file's `worktree_layout`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WorktreeLayout {
    pub create: String,
    pub remove: String,
}

/// What to do about a checked-in project file that can't be read.
pub const PROJECT_FILE_HINT: &str = "Fix its syntax: until then, the icon and actions it declares are ignored.";

/// What the project file checked into the repository declares
/// (`orbit.toml`, else T3 Code's `t3.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectFile {
    /// `orbit.toml` or `t3.json`.
    pub source: String,
    /// The file could not be read: everything it declares (icon, scripts)
    /// is ignored until its syntax is fixed.
    pub error: Option<String>,
    /// Relative to the project.
    pub icon_path: Option<String>,
    pub workspace_mode: Option<WorkspaceMode>,
    pub submodules: Option<Submodules>,
    /// Relative path of a sparse-checkout pattern file.
    pub sparse_patterns: Option<String>,
    /// Repositories inside the project to leave out (relative paths).
    pub ignore_repositories: Vec<String>,
    pub worktree_layout: Option<WorktreeLayout>,
    /// Its actions, as run targets.
    pub scripts: Vec<ProjectTarget>,
}

/// What the engine read from a project's folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectScan {
    /// `None` when the folder is in no repository.
    pub identity: Option<RepoIdentity>,
    /// Repositories one or two levels down (multi-repo projects), then the
    /// tracked folders, each with its state.
    pub repositories: Vec<RepositoryEntry>,
    /// Folders a `.code-workspace` file in the project lists that it does
    /// not track yet.
    pub suggestions: Vec<String>,
    /// An icon found in the folder (absolute path): the file's
    /// `icon_path`, a favicon, or a `<link rel="icon">`.
    pub icon: Option<String>,
    pub file: Option<ProjectFile>,
}

impl ProjectScan {
    /// The checked-in file, when it could be read.
    pub fn valid_file(&self) -> Option<&ProjectFile> {
        self.file.as_ref().filter(|f| f.error.is_none())
    }
}

/// A project's host-kept settings and what was read from its folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectSetup {
    pub settings: ProjectSettings,
    pub scan: ProjectScan,
}

impl ProjectSetup {
    pub fn grouping(&self, defaults: &ProjectDefaults) -> Resolved<ProjectGrouping> {
        resolve(self.settings.grouping, defaults.grouping, None, ProjectGrouping::default())
    }

    pub fn submodules(&self, defaults: &ProjectDefaults) -> Resolved<Submodules> {
        resolve(self.settings.submodules, defaults.submodules, self.scan.valid_file().and_then(|f| f.submodules), Submodules::default())
    }

    pub fn auto_pull(&self, defaults: &ProjectDefaults) -> Resolved<bool> {
        resolve(self.settings.auto_pull, defaults.auto_pull, None, false)
    }

    /// `global` is Settings › Workspace & Git's "Start worktrees from
    /// origin" ([`crate::NewProjectDefaults::start_from_origin`]).
    pub fn start_from_origin(&self, defaults: &ProjectDefaults, global: bool) -> Resolved<bool> {
        resolve(self.settings.start_from_origin, defaults.start_from_origin, None, global)
    }

    /// Where a new thread works: the project's own choice
    /// ([`ProjectConfig::worktree_by_default`]), the environment's, the
    /// checked-in file's, else `default` (Settings › Workspace).
    pub fn workspace_mode(&self, config: Option<&ProjectConfig>, defaults: &ProjectDefaults, default: bool) -> Resolved<WorkspaceMode> {
        let own = config.and_then(|c| c.worktree_by_default).map(WorkspaceMode::of);
        resolve(own, defaults.workspace_mode, self.scan.valid_file().and_then(|f| f.workspace_mode), WorkspaceMode::of(default))
    }

    /// The icon to draw, strongest first: the chosen one, the emoji or
    /// letters, the checked-in file's or one found in the folder, else the
    /// monogram.
    pub fn icon(&self, config: Option<&ProjectConfig>) -> ShownIcon {
        match &self.settings.icon {
            Some(ProjectIcon::Monogram) => return ShownIcon::Monogram,
            Some(ProjectIcon::Lucide(name)) => return ShownIcon::Lucide(name.clone()),
            Some(ProjectIcon::Image(path)) => return ShownIcon::Image(path.clone()),
            None => {}
        }
        if let Some(text) = config.map(|c| c.icon.trim()).filter(|t| !t.is_empty()) {
            return ShownIcon::Text(text.to_owned());
        }
        match &self.scan.icon {
            Some(path) => ShownIcon::Image(path.clone()),
            None => ShownIcon::Monogram,
        }
    }
}

/// What a project's mark shows ([`ProjectSetup::icon`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShownIcon {
    Monogram,
    /// An emoji or up to two letters.
    Text(String),
    Lucide(String),
    /// An image on the host.
    Image(String),
}

/// The key two checkouts share when they fold into one project in the
/// sidebar: the repository's under [`ProjectGrouping::Repository`], with
/// the folder inside it under `RepositoryPath`, and `None` (the folder
/// alone) under `Separate` or outside any repository.
pub fn grouping_key(path: &str, identity: Option<&RepoIdentity>, grouping: ProjectGrouping) -> Option<String> {
    let identity = identity?;
    match grouping {
        ProjectGrouping::Separate => None,
        ProjectGrouping::Repository => Some(identity.key.clone()),
        ProjectGrouping::RepositoryPath => {
            let root = identity.root.trim_end_matches(['/', '\\']);
            let rel = path.strip_prefix(root).map(|r| r.trim_start_matches(['/', '\\']).replace('\\', "/"));
            match rel {
                Some(rel) if !rel.is_empty() => Some(format!("{}::{rel}", identity.key)),
                _ => Some(identity.key.clone()),
            }
        }
    }
}

/// A file copied with a project to another machine.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct CopiedFile {
    /// Relative to the checkout, `/`-separated.
    pub path: String,
    pub data: Vec<u8>,
}

/// A repository of the user's on a forge.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RemoteRepo {
    /// `owner/name`.
    pub name: String,
    pub description: String,
    pub private: bool,
    /// What `git clone` takes.
    pub url: String,
    pub updated_ms: u64,
}

/// Where a conversation found for import comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum SessionSource {
    #[default]
    Claude,
    Codex,
    Pi,
    /// T3 Code's own database.
    T3Code,
}

impl SessionSource {
    pub fn label(self) -> &'static str {
        match self {
            SessionSource::Claude => "Claude Code",
            SessionSource::Codex => "Codex",
            SessionSource::Pi => "Pi",
            SessionSource::T3Code => "T3 Code",
        }
    }
}

/// A conversation another tool had, offered for import.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct FoundSession {
    pub source: SessionSource,
    /// The agent's session id (T3 Code: its thread id).
    pub id: String,
    /// The transcript file, or T3 Code's database.
    pub file: String,
    /// The folder it ran in.
    pub cwd: String,
    /// The repository that folder belongs to (its main checkout), else the
    /// folder: what it is grouped and imported under.
    pub repo: String,
    pub title: String,
    pub messages: u32,
    pub last_ms: u64,
    pub provider: ProviderKind,
    pub model: String,
    /// A thread imported from it exists already.
    pub imported: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_inherit_project_then_environment_then_file_then_default() {
        assert_eq!(resolve(Some(1), Some(2), Some(3), 4), Resolved { value: 1, layer: SettingLayer::Project });
        assert_eq!(resolve(None, Some(2), Some(3), 4), Resolved { value: 2, layer: SettingLayer::Environment });
        assert_eq!(resolve(None, None, Some(3), 4), Resolved { value: 3, layer: SettingLayer::File });
        assert_eq!(resolve::<i32>(None, None, None, 4), Resolved { value: 4, layer: SettingLayer::Default });
    }

    #[test]
    fn an_invalid_checked_in_file_declares_nothing() {
        let mut setup = ProjectSetup::default();
        setup.scan.file = Some(ProjectFile { source: "t3.json".into(), submodules: Some(Submodules::Skip), workspace_mode: Some(WorkspaceMode::Worktree), ..Default::default() });
        let defaults = ProjectDefaults::default();
        assert_eq!(setup.submodules(&defaults).layer, SettingLayer::File);
        assert_eq!(setup.workspace_mode(None, &defaults, false).value, WorkspaceMode::Worktree);
        setup.scan.file.as_mut().unwrap().error = Some("expected `,`".into());
        assert_eq!(setup.submodules(&defaults), Resolved { value: Submodules::Recursive, layer: SettingLayer::Default });
        assert_eq!(setup.workspace_mode(None, &defaults, false).value, WorkspaceMode::Local);
        // The project's own choice wins over the environment's.
        let config = ProjectConfig { worktree_by_default: Some(true), ..Default::default() };
        let env = ProjectDefaults { workspace_mode: Some(WorkspaceMode::Local), ..Default::default() };
        assert_eq!(setup.workspace_mode(Some(&config), &env, false).layer, SettingLayer::Project);
        assert_eq!(setup.workspace_mode(None, &env, true).value, WorkspaceMode::Local);
    }

    #[test]
    fn icons_resolve_chosen_then_emoji_then_found_then_monogram() {
        let mut setup = ProjectSetup::default();
        assert_eq!(setup.icon(None), ShownIcon::Monogram);
        setup.scan.icon = Some("/p/favicon.svg".into());
        assert_eq!(setup.icon(None), ShownIcon::Image("/p/favicon.svg".into()));
        let config = ProjectConfig { icon: "🚀".into(), ..Default::default() };
        assert_eq!(setup.icon(Some(&config)), ShownIcon::Text("🚀".into()));
        setup.settings.icon = Some(ProjectIcon::Lucide("rocket".into()));
        assert_eq!(setup.icon(Some(&config)), ShownIcon::Lucide("rocket".into()));
        setup.settings.icon = Some(ProjectIcon::Monogram);
        assert_eq!(setup.icon(Some(&config)), ShownIcon::Monogram);
    }

    #[test]
    fn remotes_are_one_key_however_they_are_written() {
        let key = |s: &str| parse_remote(s).map(|r| r.key());
        let expected = Some("github.com/pingdotgg/t3code".to_owned());
        assert_eq!(key("https://github.com/pingdotgg/t3code.git"), expected);
        assert_eq!(key("git@github.com:pingdotgg/t3code.git"), expected);
        assert_eq!(key("ssh://git@github.com:22/pingdotgg/t3code"), expected);
        assert_eq!(key("https://user@GitHub.com/pingdotgg/t3code/"), expected);
        assert_eq!(key("pingdotgg/t3code"), expected);
        assert_eq!(key("https://gitlab.com/group/sub/app.git"), Some("gitlab.com/group/sub/app".to_owned()));
        assert_eq!(key("/Users/me/code/app"), None);
        assert_eq!(key("C:\\code\\app"), None);
        assert_eq!(key("./app"), None);
    }

    #[test]
    fn a_remote_whose_host_starts_with_a_dash_is_not_a_remote() {
        assert_eq!(parse_remote("-oProxyCommand=x.github.com:o/n"), None);
        assert_eq!(parse_remote("git@-oProxyCommand=x.github.com:o/n"), None);
        assert!(parse_remote("git-host.example.com:o/n").is_some());
    }

    #[test]
    fn checkouts_group_by_repository_folder_or_not_at_all() {
        let id = RepoIdentity { key: "github.com/o/app".into(), root: "/code/app".into(), ..Default::default() };
        assert_eq!(grouping_key("/code/app", Some(&id), ProjectGrouping::Repository).as_deref(), Some("github.com/o/app"));
        assert_eq!(grouping_key("/code/app/web", Some(&id), ProjectGrouping::Repository).as_deref(), Some("github.com/o/app"));
        assert_eq!(grouping_key("/code/app/web", Some(&id), ProjectGrouping::RepositoryPath).as_deref(), Some("github.com/o/app::web"));
        assert_eq!(grouping_key("/code/app", Some(&id), ProjectGrouping::RepositoryPath).as_deref(), Some("github.com/o/app"));
        assert_eq!(grouping_key("/code/app", Some(&id), ProjectGrouping::Separate), None);
        assert_eq!(grouping_key("/code/app", None, ProjectGrouping::Repository), None);
    }

    #[test]
    fn tracked_folders_are_trimmed_unique_and_bounded() {
        let settings = ProjectSettings {
            tracked_folders: (0..200).map(|i| format!(" /f/{} /", i % 150)).chain(["/".to_owned()]).collect(),
            icon: Some(ProjectIcon::Lucide(" Rocket ".into())),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(settings.tracked_folders.len(), MAX_TRACKED_FOLDERS);
        assert_eq!(settings.tracked_folders[0], "/f/0");
        assert_eq!(settings.icon, Some(ProjectIcon::Lucide("rocket".into())));
        assert_eq!(settings.clone().sanitized(), settings);
    }

    #[test]
    fn ghq_layout_puts_clones_under_host_and_owner() {
        let plain = ProjectDefaults::default();
        assert_eq!(plain.clone_parent("o/app"), "~/Code");
        let ghq = ProjectDefaults { ghq_layout: true, base_directory: "~/src/".into(), ..Default::default() };
        assert_eq!(ghq.clone_parent("git@github.com:o/app.git"), "~/src/github.com/o");
        assert_eq!(ghq.clone_parent("/local/folder"), "~/src");
    }
}
