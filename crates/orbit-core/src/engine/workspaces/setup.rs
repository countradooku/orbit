//! Each project's setup: the settings its host keeps for it, the
//! environment's defaults, and what is read from its folder.
//!
//! * **Kept** in `<data>/project-setup.bin` beside the event log (whose
//!   layout stays as it is): one version byte, then every project's
//!   [`ProjectSettings`] and the environment's [`ProjectDefaults`] in
//!   Orbit's wire format.
//! * **Read from the folder** ([`scan`]): the repository it belongs to (so
//!   worktrees and clones of one repository fold under one project), the
//!   repositories one or two levels down (multi-repo projects), the tracked
//!   folders and their state, folders a `.code-workspace` file suggests,
//!   the checked-in project file, and an icon.
//! * **When**: on add, at startup, on `Rescan`, and whenever a file
//!   watcher sees the folder change (the project folder itself, and the
//!   parents of its tracked folders, one level, never recursive). Never on
//!   a timer: T3 Code rescanned every 30 seconds.
//! * **Auto-pull**: when a checkout's status shows its default branch
//!   clean, with no commits of its own and behind its upstream (a fetch
//!   brought new commits), it is fast-forwarded, if the project's
//!   resolved `auto_pull` says so.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use orbit_proto::*;

use super::super::orchestrator::{CommandResult, Internal, Orchestrator, Outcome};
use super::import::{project_file::checked_in_file, read, strip_json_comments};
use super::super::orchestrator::dunce_canonical as canonical;
use crate::git::Status;

pub(crate) const FILE: &str = "project-setup.bin";
const VERSION: u8 = 1;
/// Changes on disk within this pause are one rescan.
const SETTLE: Duration = Duration::from_millis(400);
/// Repositories listed inside one project, at most.
const MAX_REPOSITORIES: usize = 64;

/// What is kept between runs.
#[derive(Default, PartialEq, Debug)]
pub(crate) struct Kept {
    pub(crate) settings: HashMap<ProjectId, ProjectSettings>,
    pub(crate) defaults: ProjectDefaults,
}

pub(crate) fn load(path: &Path) -> Kept {
    let Ok(bytes) = std::fs::read(path) else { return Kept::default() };
    match bytes.split_first() {
        Some((&VERSION, rest)) => match decode::<(Vec<(ProjectId, ProjectSettings)>, ProjectDefaults)>(rest) {
            Ok((settings, defaults)) => Kept { settings: settings.into_iter().collect(), defaults },
            Err(e) => {
                log::warn!("{}: unreadable ({e}); projects use their defaults", path.display());
                Kept::default()
            }
        },
        _ => Kept::default(),
    }
}

fn save(path: &Path, kept: &Kept) -> std::io::Result<()> {
    let mut settings: Vec<(ProjectId, ProjectSettings)> =
        kept.settings.iter().filter(|(_, s)| **s != ProjectSettings::default()).map(|(p, s)| (*p, s.clone())).collect();
    settings.sort_by_key(|(p, _)| p.0);
    let mut bytes = vec![VERSION];
    encode_into(&(settings, kept.defaults.clone()), &mut bytes);
    let tmp = path.with_extension("bin.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// The setup engine's state on the orchestrator.
#[derive(Default)]
pub(crate) struct SetupState {
    pub(crate) kept: Kept,
    scans: HashMap<ProjectId, ProjectScan>,
    /// One watcher per project: its folder and its tracked folders' parents.
    watchers: HashMap<ProjectId, RecommendedWatcher>,
    /// A rescan is on its way.
    pending: HashSet<ProjectId>,
    /// Checkouts being fast-forwarded.
    pulling: HashSet<PathBuf>,
}

impl SetupState {
    pub(crate) fn open(dir: &Path) -> Self {
        Self { kept: load(&dir.join(FILE)), ..Self::default() }
    }

    pub(crate) fn is_watching(&self, project: ProjectId) -> bool {
        self.watchers.contains_key(&project)
    }
}

impl Orchestrator {
    /// Every project's setup, for the snapshot.
    pub(crate) fn project_setup_snapshot(&self) -> Vec<(ProjectId, ProjectSetup)> {
        let mut all: Vec<(ProjectId, ProjectSetup)> = self.store.projects().iter().map(|p| (p.id, self.project_setup(p.id))).collect();
        all.retain(|(_, s)| *s != ProjectSetup::default());
        all
    }

    pub(crate) fn project_defaults(&self) -> &ProjectDefaults {
        &self.workspaces.setup.kept.defaults
    }

    pub(crate) fn project_setup(&self, project: ProjectId) -> ProjectSetup {
        let setup = &self.workspaces.setup;
        ProjectSetup {
            settings: setup.kept.settings.get(&project).cloned().unwrap_or_default(),
            scan: setup.scans.get(&project).cloned().unwrap_or_default(),
        }
    }

    fn save_setup(&self) -> Result<(), String> {
        save(&self.store.dir().join(FILE), &self.workspaces.setup.kept).map_err(|e| format!("Couldn’t save the project settings: {e}"))
    }

    /// `WorkspaceCommand::SetSetup`.
    pub(crate) fn set_project_setup(&mut self, project: ProjectId, settings: ProjectSettings) -> CommandResult {
        if self.store.project(project).is_none() {
            return Err("That project no longer exists.".into());
        }
        let settings = settings.sanitized();
        let before = self.workspaces.setup.kept.settings.insert(project, settings.clone());
        if let Err(e) = self.save_setup() {
            match before {
                Some(before) => self.workspaces.setup.kept.settings.insert(project, before),
                None => self.workspaces.setup.kept.settings.remove(&project),
            };
            return Err(e);
        }
        self.emit(Event::ProjectSetup { project, setup: Box::new(self.project_setup(project)) });
        // Tracked folders changed what is watched and listed.
        self.watch_setup(project);
        self.rescan_project(project);
        Ok(Reply::Done)
    }

    /// Moves each project's "Start new worktrees from the remote" from its
    /// worktree overrides ([`ProjectWorktrees::start_from_origin`], once a
    /// row of its own) to its setup, where Settings › Projects shows it;
    /// the worktree override wins, as it did. Call at startup.
    pub(crate) fn fold_project_start_from_origin(&mut self) {
        let mut prefs = self.thread_prefs().clone();
        let mut moved = false;
        for (project, overrides) in &mut prefs.worktrees.projects {
            let Some(on) = overrides.start_from_origin.take() else { continue };
            moved = true;
            let mut settings = self.project_setup(*project).settings;
            if settings.start_from_origin != Some(on) && self.store.project(*project).is_some() {
                settings.start_from_origin = Some(on);
                if let Err(e) = self.set_project_setup(*project, settings) {
                    log::warn!("{e}");
                    return;
                }
            }
        }
        if moved {
            let mut next = self.threads_snapshot();
            next.prefs = prefs.sanitized();
            if let Err(e) = self.set_threads_state(next) {
                log::warn!("{e}");
            }
        }
    }

    /// `WorkspaceCommand::SetDefaults`.
    pub(crate) fn set_project_defaults(&mut self, defaults: ProjectDefaults) -> CommandResult {
        let defaults = defaults.sanitized();
        let before = std::mem::replace(&mut self.workspaces.setup.kept.defaults, defaults.clone());
        if let Err(e) = self.save_setup() {
            self.workspaces.setup.kept.defaults = before;
            return Err(e);
        }
        self.emit(Event::ProjectDefaults(Box::new(defaults)));
        Ok(Reply::Done)
    }

    /// `WorkspaceCommand::Rescan`.
    pub(crate) fn rescan_command(&mut self, project: ProjectId) -> Outcome {
        if self.store.project(project).is_none() {
            return Outcome::Ready(Err("That project no longer exists.".into()));
        }
        self.rescan_project(project);
        Outcome::Ready(Ok(Reply::Done))
    }

    /// Reads the project's folder on the blocking pool; a change goes out.
    pub(crate) fn rescan_project(&mut self, project: ProjectId) {
        let Some(p) = self.store.project(project) else { return };
        let root = PathBuf::from(&p.path);
        let settings = self.workspaces.setup.kept.settings.get(&project).cloned().unwrap_or_default();
        let tx = self.internal_tx.clone();
        tokio::task::spawn_blocking(move || {
            let scanned = scan(&root, &settings, dirs::home_dir().as_deref());
            let work = move |this: &mut Orchestrator| this.scanned(project, scanned);
            let _ = crossfire::BlockingTxTrait::send(&tx, Internal::Run(Box::new(work)));
        });
    }

    fn scanned(&mut self, project: ProjectId, scan: ProjectScan) {
        if self.store.project(project).is_none() {
            return;
        }
        if self.workspaces.setup.scans.get(&project) == Some(&scan) {
            return;
        }
        if let Some(error) = scan.file.as_ref().and_then(|f| f.error.as_ref().map(|e| (f.source.clone(), e.clone())))
            && self.workspaces.setup.scans.get(&project).and_then(|s| s.file.as_ref()).and_then(|f| f.error.as_ref()) != Some(&error.1)
        {
            log::warn!("project {project}: {} can’t be read: {}", error.0, error.1);
        }
        self.workspaces.setup.scans.insert(project, scan);
        self.emit(Event::ProjectSetup { project, setup: Box::new(self.project_setup(project)) });
    }

    /// Watches the project's folder (one level) and its tracked folders'
    /// parents, rescanning after a burst of changes.
    pub(crate) fn watch_setup(&mut self, project: ProjectId) {
        let Some(p) = self.store.project(project) else { return };
        let mut folders = vec![PathBuf::from(&p.path)];
        if let Some(settings) = self.workspaces.setup.kept.settings.get(&project) {
            for folder in &settings.tracked_folders {
                let folder = PathBuf::from(folder);
                // A tracked folder appearing or going shows in its parent.
                folders.extend(folder.parent().map(Path::to_owned));
                folders.push(folder);
            }
        }
        let tx = self.internal_tx.clone();
        let handler = move |event: notify::Result<notify::Event>| {
            if event.is_err() {
                return;
            }
            let work = move |this: &mut Orchestrator| this.folder_changed(project);
            let _ = crossfire::BlockingTxTrait::send(&tx, Internal::Run(Box::new(work)));
        };
        let watcher = match notify::recommended_watcher(handler) {
            Ok(mut watcher) => {
                folders.sort();
                folders.dedup();
                for folder in folders.iter().filter(|f| f.is_dir()) {
                    if let Err(e) = watcher.watch(folder, RecursiveMode::NonRecursive) {
                        log::debug!("not watching {}: {e}", folder.display());
                    }
                }
                watcher
            }
            Err(e) => {
                log::debug!("no watcher for project {project}: {e}");
                return;
            }
        };
        self.workspaces.setup.watchers.insert(project, watcher);
    }

    /// Something changed in a watched folder: rescan once it settles.
    fn folder_changed(&mut self, project: ProjectId) {
        if !self.workspaces.setup.pending.insert(project) {
            return;
        }
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(SETTLE).await;
            let work = move |this: &mut Orchestrator| {
                this.workspaces.setup.pending.remove(&project);
                this.rescan_project(project);
            };
            let _ = crossfire::BlockingTxTrait::send(&tx, Internal::Run(Box::new(work)));
        });
    }

    /// A project is watched (added, started, unarchived): scan it.
    pub(crate) fn setup_project(&mut self, project: ProjectId) {
        self.watch_setup(project);
        self.rescan_project(project);
    }

    /// A project went away, or was archived.
    pub(crate) fn forget_setup(&mut self, project: ProjectId, removed: bool) {
        let setup = &mut self.workspaces.setup;
        setup.watchers.remove(&project);
        if !removed {
            return;
        }
        setup.scans.remove(&project);
        if setup.kept.settings.remove(&project).is_some()
            && let Err(e) = self.save_setup()
        {
            log::warn!("{e}");
        }
    }

    /// A checkout's status changed: fast-forward the default branch of a
    /// project that asks for it, when it is clean, has no commits of its
    /// own and is behind its upstream.
    pub(crate) fn maybe_auto_pull(&mut self, folder: &Path, status: Option<&Status>) {
        let Some(status) = status else { return };
        let defaults = self.workspaces.setup.kept.defaults.clone();
        let wants = self.store.projects().iter().filter(|p| Path::new(&p.path) == folder).any(|p| {
            let base = p.base_branch.as_deref();
            self.project_setup(p.id).auto_pull(&defaults).value && should_auto_pull(status, base)
        });
        if !wants || !self.workspaces.setup.pulling.insert(folder.to_owned()) {
            return;
        }
        let (git, tx, folder) = (self.git.clone(), self.internal_tx.clone(), folder.to_owned());
        tokio::spawn(async move {
            let result = git.pull(&folder, false, &mut |_| {}).await;
            if let Err(e) = &result {
                log::info!("auto-pull of {} skipped: {e}", folder.display());
            }
            let work = move |this: &mut Orchestrator| {
                this.workspaces.setup.pulling.remove(&folder);
            };
            let _ = crossfire::BlockingTxTrait::send(&tx, Internal::Run(Box::new(work)));
        });
    }
}

/// Whether a checkout in this state is fast-forwarded: on its default
/// branch (`base`, else `main` or `master`), with an upstream it is behind,
/// no commits of its own and nothing changed, untracked included.
pub(crate) fn should_auto_pull(status: &Status, base: Option<&str>) -> bool {
    let Some(branch) = status.branch.as_deref() else { return false };
    let default = match base {
        Some(base) => branch == base,
        None => matches!(branch, "main" | "master"),
    };
    default && status.upstream.is_some() && status.behind > 0 && status.ahead == 0 && status.files.is_empty() && status.conflicted.is_empty()
}

// ── Reading the folder ───────────────────────────────────────────────────

/// Everything the setup reads from a project's folder.
pub(crate) fn scan(root: &Path, settings: &ProjectSettings, home: Option<&Path>) -> ProjectScan {
    let file = checked_in_file(root);
    let valid = file.as_ref().filter(|f| f.error.is_none());
    let ignore: &[String] = valid.map_or(&[], |f| &f.ignore_repositories);
    let mut repositories = discover_repositories(root, ignore);
    repositories.extend(settings.tracked_folders.iter().map(|folder| {
        let path = Path::new(folder);
        RepositoryEntry { path: folder.clone(), label: label_of(path, root, home), state: state_of(path), tracked: true }
    }));
    ProjectScan {
        identity: identity(root),
        suggestions: workspace_suggestions(root, &settings.tracked_folders),
        icon: detect_icon(root, valid.and_then(|f| f.icon_path.as_deref())),
        repositories,
        file,
    }
}

fn state_of(path: &Path) -> RepositoryState {
    if !path.is_dir() {
        RepositoryState::Missing
    } else if path.join(".git").exists() {
        RepositoryState::Git
    } else {
        RepositoryState::Folder
    }
}

/// Relative to the project when inside it, else with the home folder as `~`.
fn label_of(path: &Path, root: &Path, home: Option<&Path>) -> String {
    if let Ok(rel) = path.strip_prefix(root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    if let Some(rel) = home.and_then(|h| path.strip_prefix(h).ok()) {
        return format!("~/{}", rel.to_string_lossy().replace('\\', "/"));
    }
    path.display().to_string()
}

/// The repository `folder` is in: the checkout's top, its remote, and the
/// key every clone and worktree of it shares. Read from the files git
/// keeps, without running git.
pub(crate) fn identity(folder: &Path) -> Option<RepoIdentity> {
    let top = folder.ancestors().find(|dir| dir.join(".git").exists())?;
    let dot_git = top.join(".git");
    let worktree = dot_git.is_file();
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let target = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
        top.join(target)
    };
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(rel) => git_dir.join(rel.trim()),
        Err(_) => git_dir,
    };
    let common = canonical(&common).unwrap_or(common);
    let remote = std::fs::read_to_string(common.join("config")).ok().and_then(|c| remote_url(&c));
    let parsed = remote.as_deref().and_then(parse_remote);
    // A worktree's own folder name is not the repository's.
    let main = if common.file_name().is_some_and(|n| n == ".git") { common.parent().unwrap_or(top) } else { top };
    let folder_name = || main.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Some(RepoIdentity {
        key: match &parsed {
            Some(remote) => remote.key(),
            None => format!("local:{}", common.display()),
        },
        name: match &parsed {
            Some(remote) if !remote.owner.is_empty() => format!("{}/{}", remote.owner, remote.name),
            Some(remote) => remote.name.clone(),
            None => folder_name(),
        },
        remote,
        root: top.display().to_string(),
        worktree,
    })
}

/// The `origin` remote's address in a git config, else the first remote's.
fn remote_url(config: &str) -> Option<String> {
    let mut remotes: Vec<(String, String)> = Vec::new();
    let mut section: Option<String> = None;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line
                .strip_prefix("[remote")
                .and_then(|rest| rest.trim().strip_suffix(']'))
                .map(|name| name.trim().trim_matches('"').to_owned());
            continue;
        }
        if let (Some(name), Some((key, value))) = (&section, line.split_once('='))
            && key.trim() == "url"
        {
            remotes.push((name.clone(), value.trim().trim_matches('"').to_owned()));
        }
    }
    remotes.iter().find(|(name, _)| name == "origin").or(remotes.first()).map(|(_, url)| url.clone())
}

/// Whether `dir` is a repository of its own: its `.git` is a folder, or a
/// file pointing at a submodule's git folder (not another repository's
/// worktree).
fn is_repository(dir: &Path) -> bool {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        return true;
    }
    std::fs::read_to_string(&dot_git).is_ok_and(|text| !text.replace('\\', "/").contains("/worktrees/"))
}

/// Folders never looked into for repositories.
fn skipped(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target" | "dist" | "build" | "vendor" | "Pods")
}

fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !skipped(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs
}

/// Repositories inside the project: one level down, and one more inside
/// folders that are not repositories (`packages/`, `src/`). `ignore` holds
/// relative paths to leave out.
pub(crate) fn discover_repositories(root: &Path, ignore: &[String]) -> Vec<RepositoryEntry> {
    let mut found = Vec::new();
    for child in subfolders(root) {
        if is_repository(&child) {
            found.push(child);
            continue;
        }
        found.extend(subfolders(&child).into_iter().filter(|g| is_repository(g)));
    }
    found
        .into_iter()
        .map(|path| (path.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default(), path))
        .filter(|(rel, _)| !ignore.iter().any(|i| i == rel))
        .take(MAX_REPOSITORIES)
        .map(|(label, path)| RepositoryEntry { path: path.display().to_string(), label, state: RepositoryState::Git, tracked: false })
        .collect()
}

/// Folders `.code-workspace` files in the project list, outside it and not
/// tracked yet.
pub(crate) fn workspace_suggestions(root: &Path, tracked: &[String]) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut files: Vec<PathBuf> =
        entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "code-workspace")).collect();
    files.sort();
    let mut out: Vec<String> = Vec::new();
    for file in files.iter().take(8) {
        let Some(text) = read(file) else { continue };
        let Ok(value) = sonic_rs::from_str::<sonic_rs::Value>(&strip_json_comments(&text)) else { continue };
        use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
        for folder in value.get("folders").and_then(|f| f.as_array()).into_iter().flat_map(|a| a.iter()) {
            let Some(path) = folder.get("path").and_then(|p| p.as_str()) else { continue };
            let joined = file.parent().unwrap_or(root).join(path);
            let resolved = canonical(&joined).unwrap_or_else(|_| normalize(&joined));
            let root = canonical(root).unwrap_or_else(|_| root.to_owned());
            if resolved.starts_with(&root) {
                continue;
            }
            let text = resolved.display().to_string();
            if !tracked.contains(&text) && !out.contains(&text) {
                out.push(text);
            }
        }
    }
    out
}

/// `a/./b/../c` as `a/c`, without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Favicons and icons checked, in order (T3 Code's list, without the
/// macOS `.icns` files Orbit can't draw).
const ICON_CANDIDATES: &[&str] = &[
    "favicon.svg",
    "favicon.ico",
    "favicon.png",
    "public/favicon.svg",
    "public/favicon.ico",
    "public/favicon.png",
    "app/favicon.ico",
    "app/favicon.png",
    "app/icon.svg",
    "app/icon.png",
    "app/icon.ico",
    "src/favicon.ico",
    "src/favicon.svg",
    "src/app/favicon.ico",
    "src/app/icon.svg",
    "src/app/icon.png",
    "assets/icon.svg",
    "assets/icon.png",
    "assets/logo.svg",
    "assets/logo.png",
    ".idea/icon.svg",
];
/// Flutter's default favicon ranks below icons the source declares.
const FALLBACK_ICON: &str = "web/favicon.png";
/// Pages whose `<link rel="icon">` names the icon.
const ICON_SOURCES: &[&str] = &[
    "index.html",
    "public/index.html",
    "app/routes/__root.tsx",
    "src/routes/__root.tsx",
    "app/root.tsx",
    "src/root.tsx",
    "src/index.html",
];
/// Bytes of a page read when looking for its icon link.
const ICON_SOURCE_BYTES: usize = 128 * 1024;

/// The project's icon: the checked-in file's, a well-known favicon, the
/// icon a page links, else Flutter's default.
pub(crate) fn detect_icon(root: &Path, declared: Option<&str>) -> Option<String> {
    let found = |p: PathBuf| p.is_file().then(|| p.display().to_string());
    if let Some(path) = declared.and_then(|d| found(root.join(d))) {
        return Some(path);
    }
    if let Some(path) = ICON_CANDIDATES.iter().find_map(|c| found(root.join(c))) {
        return Some(path);
    }
    for source in ICON_SOURCES {
        let page = root.join(source);
        let Ok(bytes) = std::fs::read(&page) else { continue };
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(ICON_SOURCE_BYTES)]);
        for href in icon_links(&text) {
            let href = href.split(['?', '#']).next().unwrap_or_default();
            if href.is_empty() || href.contains("://") || href.starts_with("data:") || href.starts_with("//") {
                continue;
            }
            let rel = href.trim_start_matches('/');
            if rel.split('/').any(|p| p == "..") {
                continue;
            }
            let near = page.parent().unwrap_or(root).join(rel);
            if let Some(path) = [root.join("public").join(rel), near, root.join(rel)].into_iter().find_map(found) {
                return Some(path);
            }
        }
    }
    found(root.join(FALLBACK_ICON))
}

/// The `href` of every `<link>` whose `rel` has the `icon` token, outside
/// comments, in order; also JSX objects `{ rel: "icon", href: "…" }`.
fn icon_links(text: &str) -> Vec<String> {
    let mut clean = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        clean.push_str(&rest[..start]);
        rest = match rest[start + 4..].find("-->") {
            Some(end) => &rest[start + 4 + end + 3..],
            None => "",
        };
    }
    clean.push_str(rest);
    let lower = clean.to_ascii_lowercase();
    let mut hrefs = Vec::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("<link") {
        let start = at + start;
        let end = lower[start..].find('>').map_or(lower.len(), |e| start + e);
        let tag = &clean[start + 5..end];
        let attrs = attributes(tag);
        let is_icon = attrs.iter().any(|(k, v)| k.eq_ignore_ascii_case("rel") && v.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("icon")));
        if is_icon && let Some((_, href)) = attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case("href")) {
            hrefs.push(href.clone());
        }
        at = end.max(start + 5);
    }
    // Route files declare links as objects.
    for object in clean.split('{').skip(1) {
        let object = object.split('}').next().unwrap_or_default();
        let value = |key: &str| {
            let at = object.find(&format!("{key}:")).or_else(|| object.find(&format!("\"{key}\":")))?;
            let after = object[at..].split_once(':')?.1.trim_start();
            let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            after[1..].split(quote).next().map(str::to_owned)
        };
        if value("rel").is_some_and(|r| r.split_ascii_whitespace().any(|t| t == "icon"))
            && let Some(href) = value("href")
        {
            hrefs.push(href);
        }
    }
    hrefs
}

/// An HTML tag's attributes: `name`, `name=value`, `name="value"`.
fn attributes(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = tag.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c.is_whitespace() || c == '/' {
            continue;
        }
        let mut end = i + c.len_utf8();
        while let Some(&(j, c)) = chars.peek() {
            if c.is_whitespace() || c == '=' {
                break;
            }
            end = j + c.len_utf8();
            chars.next();
        }
        let name = tag[i..end].to_owned();
        while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek().is_none_or(|(_, c)| *c != '=') {
            out.push((name, String::new()));
            continue;
        }
        chars.next();
        while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
            chars.next();
        }
        let value = match chars.peek().copied() {
            Some((j, q)) if q == '"' || q == '\'' => {
                chars.next();
                let close = tag[j + 1..].find(q).map_or(tag.len(), |e| j + 1 + e);
                while chars.peek().is_some_and(|(k, _)| *k <= close) {
                    chars.next();
                }
                tag[j + 1..close].to_owned()
            }
            Some((j, _)) => {
                let mut end = j;
                while let Some(&(k, c)) = chars.peek() {
                    if c.is_whitespace() {
                        break;
                    }
                    end = k + c.len_utf8();
                    chars.next();
                }
                tag[j..end].to_owned()
            }
            None => String::new(),
        };
        out.push((name, value));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(list: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for path in list {
            let path = dir.path().join(path);
            if path.to_string_lossy().ends_with('/') {
                std::fs::create_dir_all(&path).unwrap();
            } else {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, "x").unwrap();
            }
        }
        dir
    }

    #[test]
    fn kept_settings_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert_eq!(load(&path), Kept::default());
        let kept = Kept {
            settings: [(ProjectId(4), ProjectSettings { auto_pull: Some(true), tracked_folders: vec!["/x".into()], ..Default::default() })].into(),
            defaults: ProjectDefaults { ghq_layout: true, base_directory: "~/src".into(), ..Default::default() },
        };
        save(&path, &kept).unwrap();
        assert_eq!(load(&path), kept);
        std::fs::write(&path, [VERSION, 0xff]).unwrap();
        assert_eq!(load(&path), Kept::default());
    }

    #[test]
    fn identity_is_shared_by_a_clone_and_its_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("app");
        std::fs::create_dir_all(main.join(".git/worktrees/topic")).unwrap();
        std::fs::write(main.join(".git/config"), "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://github.com/else/app\n[remote \"origin\"]\n\turl = git@github.com:Owner/App.git\n").unwrap();
        std::fs::write(main.join(".git/worktrees/topic/commondir"), "../..\n").unwrap();
        let wt = dir.path().join("wt");
        std::fs::create_dir_all(wt.join("src")).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", main.join(".git/worktrees/topic").display())).unwrap();
        let a = identity(&main).unwrap();
        let b = identity(&wt.join("src")).unwrap();
        assert_eq!(a.key, "github.com/owner/app");
        assert_eq!(a.key, b.key);
        assert_eq!(a.name, "Owner/App");
        assert_eq!(b.root, wt.display().to_string(), "the worktree's own top");
        assert!(!a.worktree && b.worktree);
        // Without a remote the shared git folder is the key.
        let local = dir.path().join("local");
        std::fs::create_dir_all(local.join(".git")).unwrap();
        let id = identity(&local).unwrap();
        assert!(id.key.starts_with("local:"), "{}", id.key);
        assert_eq!(id.name, "local");
        assert!(identity(&dir.path().join("nowhere")).is_none() || identity(dir.path()).is_none());
    }

    #[test]
    fn repositories_are_found_one_or_two_levels_down() {
        let dir = tree(&["api/.git/", "web/.git/", "packages/core/.git/", "packages/notes.txt", "vendor/big/.git/", ".hidden/x/.git/", "docs/"]);
        // A worktree of another repository is not one of the project's.
        std::fs::create_dir_all(dir.path().join("wt")).unwrap();
        std::fs::write(dir.path().join("wt/.git"), "gitdir: /else/.git/worktrees/wt").unwrap();
        let labels = |ignore: &[String]| discover_repositories(dir.path(), ignore).into_iter().map(|r| r.label).collect::<Vec<_>>();
        assert_eq!(labels(&[]), vec!["api", "packages/core", "web"]);
        assert_eq!(labels(&["web".into()]), vec!["api", "packages/core"]);
    }

    #[test]
    fn tracked_folders_report_their_state_and_workspaces_suggest_more() {
        let outside = tree(&["repo/.git/", "plain/"]);
        let o = canonical(outside.path()).unwrap();
        let project = tempfile::tempdir().unwrap();
        let ws = format!(
            "{{\n // comment\n \"folders\": [{{\"path\": \".\"}}, {{\"path\": \"{}\"}}, {{\"path\": \"{}\"}},],\n}}",
            o.join("repo").display().to_string().replace('\\', "\\\\"),
            o.join("plain").display().to_string().replace('\\', "\\\\")
        );
        std::fs::write(project.path().join("team.code-workspace"), ws).unwrap();
        let settings = ProjectSettings {
            tracked_folders: vec![o.join("repo").display().to_string(), o.join("gone").display().to_string()],
            ..Default::default()
        };
        let scan = scan(project.path(), &settings, None);
        let states: Vec<(RepositoryState, bool)> = scan.repositories.iter().map(|r| (r.state, r.tracked)).collect();
        assert_eq!(states, vec![(RepositoryState::Git, true), (RepositoryState::Missing, true)]);
        assert_eq!(scan.suggestions, vec![o.join("plain").display().to_string()], "the project and tracked folders are left out");
    }

    #[test]
    fn icons_come_from_the_file_then_favicons_then_links() {
        let dir = tree(&["assets/logo.svg", "public/favicon.ico"]);
        let root = dir.path();
        assert!(detect_icon(root, Some("assets/logo.svg")).unwrap().ends_with("logo.svg"));
        assert!(detect_icon(root, None).unwrap().ends_with("favicon.ico"));
        let linked = tree(&["public/brand/mark.png", "web/favicon.png"]);
        std::fs::write(linked.path().join("index.html"), "<!-- <link rel=\"icon\" href=\"/old.png\"> -->\n<link href='/brand/mark.png?v=2' rel='shortcut icon'>").unwrap();
        assert!(detect_icon(linked.path(), None).unwrap().replace('\\', "/").ends_with("public/brand/mark.png"));
        let routes = tree(&["public/r.svg"]);
        std::fs::create_dir_all(routes.path().join("src/routes")).unwrap();
        std::fs::write(routes.path().join("src/routes/__root.tsx"), "links: [{ rel: 'icon', href: '/r.svg' }]").unwrap();
        assert!(detect_icon(routes.path(), None).unwrap().ends_with("r.svg"));
        let flutter = tree(&["web/favicon.png"]);
        assert!(detect_icon(flutter.path(), None).unwrap().ends_with("favicon.png"));
        assert_eq!(detect_icon(tree(&[]).path(), None), None);
    }

    #[test]
    fn only_a_clean_default_branch_without_commits_of_its_own_is_pulled() {
        let clean = Status { branch: Some("main".into()), upstream: Some("origin/main".into()), behind: 3, ..Default::default() };
        assert!(should_auto_pull(&clean, None));
        assert!(should_auto_pull(&clean, Some("main")));
        assert!(!should_auto_pull(&clean, Some("develop")), "another branch");
        assert!(!should_auto_pull(&Status { ahead: 1, ..clean.clone() }, None), "local commits");
        assert!(!should_auto_pull(&Status { behind: 0, ..clean.clone() }, None), "nothing to pull");
        assert!(!should_auto_pull(&Status { upstream: None, ..clean.clone() }, None), "no upstream");
        let dirty = Status { files: vec![FileChange { path: "a".into(), kind: ChangeKind::Added, additions: 1, deletions: 0 }], ..clean };
        assert!(!should_auto_pull(&dirty, None), "untracked or changed files");
    }
}
