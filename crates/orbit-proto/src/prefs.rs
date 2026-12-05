//! Host-kept preferences for project scripts and worktrees that the logged
//! records don't carry: the environment's default run targets with each
//! project's override, what a target does when its thread settles, how
//! worktrees are kept and cleaned beyond Settings › Maintenance, each
//! project's worktree overrides, and the approvals of checked-in commands.
//!
//! They live in [`crate::ThreadPrefs`] (`ThreadPrefs::scripts` and
//! `ThreadPrefs::worktrees`), which the engine keeps in its own versioned
//! file beside the logs, so [`crate::ProjectConfig`], [`crate::ProjectTarget`]
//! and [`crate::Settings`] keep their logged layouts.

use bitcode::{Decode, Encode};

use crate::ids::*;
use crate::settings::WorktreeCleanup;
use crate::threads::BranchNaming;
use crate::workspace::{ProjectConfig, ProjectTarget};

/// Default run targets kept at most.
pub const MAX_DEFAULT_TARGETS: usize = 50;
/// Sparse-checkout patterns kept per project at most.
pub const MAX_SPARSE_PATTERNS: usize = 200;
/// Repositories a multi-repo worktree remembers per project at most.
pub const MAX_WORKTREE_REPOS: usize = 128;
/// Words in the error of a worktree refused because the project's
/// checked-in worktree command isn't approved: the client offers to review
/// it ([`crate::ThreadsCommand::ApproveLayout`]).
pub const LAYOUT_NOT_APPROVED: &str = "needs your approval before it runs";

/// How long a checked-in worktree command may run.
pub const LAYOUT_TIMEOUT_SECONDS: u64 = 10 * 60;

/// The environment's run targets and what each target does on settle.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ScriptPrefs {
    /// Targets every project has unless it keeps its own list.
    pub defaults: Vec<ProjectTarget>,
    /// Projects that keep their own list even while it is empty. A project
    /// with targets of its own always keeps them.
    pub own: Vec<ProjectId>,
    /// Per-target behaviour; a target not listed does nothing extra.
    pub flags: Vec<TargetFlags>,
}

/// What one target does besides running when asked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TargetFlags {
    /// The project whose list holds the target; `None` for the defaults.
    pub project: Option<ProjectId>,
    /// The target's name.
    pub target: String,
    /// Runs in the thread's worktree when the thread settles (never in a
    /// main checkout). Settle runs go one at a time across the host; the
    /// terminal closes when it succeeds and stays when it fails.
    pub run_on_settle: bool,
    /// Stops the target (its terminal and what it started) when the thread
    /// settles.
    pub stop_on_settle: bool,
    /// Opens the preview browser at the target's address when it starts.
    pub open_preview: bool,
}

impl TargetFlags {
    pub fn is_default(&self) -> bool {
        !self.run_on_settle && !self.stop_on_settle && !self.open_preview
    }
}

impl ScriptPrefs {
    /// The preferences with every invariant enforced. Idempotent.
    pub fn sanitized(mut self) -> Self {
        let config = ProjectConfig { targets: std::mem::take(&mut self.defaults), ..Default::default() }.sanitized();
        self.defaults = config.targets;
        self.defaults.truncate(MAX_DEFAULT_TARGETS);
        self.own.sort_by_key(|p| p.0);
        self.own.dedup();
        for flags in &mut self.flags {
            flags.target = flags.target.trim().to_owned();
        }
        let mut seen: Vec<(Option<ProjectId>, String)> = Vec::new();
        // The last given wins.
        let mut out: Vec<TargetFlags> = Vec::new();
        for flags in std::mem::take(&mut self.flags).into_iter().rev() {
            let key = (flags.project, flags.target.clone());
            if flags.target.is_empty() || flags.is_default() || seen.contains(&key) {
                seen.push(key);
                continue;
            }
            seen.push(key);
            out.push(flags);
        }
        out.reverse();
        self.flags = out;
        self
    }

    /// Whether `project` runs the environment's defaults: it keeps no list
    /// of its own.
    pub fn uses_defaults(&self, project: ProjectId, config: Option<&ProjectConfig>) -> bool {
        config.is_none_or(|c| c.targets.is_empty()) && !self.own.contains(&project)
    }

    /// The targets `project` runs: its own, else the defaults.
    pub fn targets<'a>(&'a self, project: ProjectId, config: Option<&'a ProjectConfig>) -> &'a [ProjectTarget] {
        if self.uses_defaults(project, config) {
            &self.defaults
        } else {
            config.map(|c| c.targets.as_slice()).unwrap_or(&[])
        }
    }

    /// One of the targets `project` runs, by name.
    pub fn target<'a>(&'a self, project: ProjectId, config: Option<&'a ProjectConfig>, name: &str) -> Option<&'a ProjectTarget> {
        self.targets(project, config).iter().find(|t| t.name == name)
    }

    /// What the target `name` of `project` does besides running.
    pub fn flags(&self, project: ProjectId, config: Option<&ProjectConfig>, name: &str) -> TargetFlags {
        let owner = (!self.uses_defaults(project, config)).then_some(project);
        self.flags_in(owner, name)
    }

    /// The flags of a target in one list (`None`: the defaults).
    pub fn flags_in(&self, owner: Option<ProjectId>, name: &str) -> TargetFlags {
        self.flags
            .iter()
            .find(|f| f.project == owner && f.target == name)
            .cloned()
            .unwrap_or(TargetFlags { project: owner, target: name.to_owned(), ..Default::default() })
    }

    /// Sets one target's flags.
    pub fn set_flags(&mut self, flags: TargetFlags) {
        self.flags.retain(|f| !(f.project == flags.project && f.target == flags.target));
        if !flags.is_default() {
            self.flags.push(flags);
        }
    }

    /// `project` goes back to the defaults: its own flags go, and it stops
    /// keeping an empty list. Its own targets are cleared by the caller
    /// (they are on its logged configuration).
    pub fn reset(&mut self, project: ProjectId) {
        self.own.retain(|p| *p != project);
        self.flags.retain(|f| f.project != Some(project));
    }
}

/// Which local changes keep a worktree from automatic cleanup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum KeepWorktrees {
    /// Tracked edits and untracked files; ignored files (`.env`, build
    /// output) don't count.
    #[default]
    Uncommitted,
    /// Also ignored files, except `node_modules`.
    AnyLocalFiles,
    /// Tracked edits only.
    EditedTracked,
}

impl KeepWorktrees {
    pub const ALL: [KeepWorktrees; 3] = [KeepWorktrees::Uncommitted, KeepWorktrees::AnyLocalFiles, KeepWorktrees::EditedTracked];

    pub fn label(self) -> &'static str {
        match self {
            KeepWorktrees::Uncommitted => "Uncommitted changes",
            KeepWorktrees::AnyLocalFiles => "Any local files",
            KeepWorktrees::EditedTracked => "Edited tracked files",
        }
    }
}

/// How a project's worktrees are cleaned up.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum CleanupOverride {
    /// As Settings › Maintenance says.
    #[default]
    Inherit,
    /// Never by itself.
    Off,
    /// Its own rules.
    Custom(WorktreeCleanup),
}

/// How a new worktree checks out submodules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Submodules {
    /// Every submodule, nested ones too.
    #[default]
    Recursive,
    /// Only the repository's own submodules.
    TopLevel,
    /// None.
    Skip,
}

impl Submodules {
    pub const ALL: [Submodules; 3] = [Submodules::Recursive, Submodules::TopLevel, Submodules::Skip];

    pub fn label(self) -> &'static str {
        match self {
            Submodules::Recursive => "Recursive",
            Submodules::TopLevel => "Top level only",
            Submodules::Skip => "Skip",
        }
    }

    /// As a checked-in file writes it (`recursive`, `top-level`, `none`).
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "recursive" => Some(Submodules::Recursive),
            "top-level" | "toplevel" | "top" => Some(Submodules::TopLevel),
            "none" | "skip" | "off" => Some(Submodules::Skip),
            _ => None,
        }
    }
}

/// One project's worktree overrides; `None` follows the environment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectWorktrees {
    pub branch_naming: Option<BranchNaming>,
    /// Sanitized like [`crate::ThreadPrefs::branch_prefix`].
    pub branch_prefix: Option<String>,
    /// Added to the branch name instructions for this project.
    pub branch_instructions: Option<String>,
    /// Retired: read once at startup into the project's setup
    /// ([`crate::ProjectSettings::start_from_origin`]), then cleared.
    /// Nothing else reads it.
    pub start_from_origin: Option<bool>,
    pub cleanup: CleanupOverride,
    /// `None` follows the checked-in file, else recursive.
    pub submodules: Option<Submodules>,
    /// Sparse-checkout patterns (non-cone); empty follows the checked-in
    /// file, else the whole tree.
    pub sparse: Vec<String>,
    /// In a project folder holding several repositories: the ones a new
    /// worktree checks out (paths relative to the project folder), as last
    /// chosen. `None` takes all of them when there are at most eight.
    pub repos: Option<Vec<String>>,
}

impl ProjectWorktrees {
    pub fn is_default(&self) -> bool {
        self == &ProjectWorktrees::default()
    }
}

/// A command from a checked-in file that runs to make or remove a
/// worktree, approved by a person for its exact text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum LayoutKind {
    Create,
    Remove,
}

impl LayoutKind {
    pub fn label(self) -> &'static str {
        match self {
            LayoutKind::Create => "Create",
            LayoutKind::Remove => "Remove",
        }
    }
}

/// A person's approval of one checked-in command.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct LayoutApproval {
    pub project: ProjectId,
    pub kind: LayoutKind,
    /// The approved text; one changed character asks again.
    pub command: String,
    pub approved_ms: u64,
}

/// A person's approval of a repository's push hook, pinned to the hook's
/// exact contents.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct HookApproval {
    /// The repository's root (the main checkout), absolute.
    pub repo: String,
    /// The hook's name (`pre-push`).
    pub hook: String,
    /// BLAKE3 of the hook file, hex.
    pub digest: String,
    pub approved_ms: u64,
}

/// Worktree policies beyond Settings › Maintenance.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WorktreePrefs {
    pub keep: KeepWorktrees,
    /// With "Remove when settled": how many days after settling (0: the
    /// next cleanup run).
    pub settled_after_days: u16,
    /// The inactive and settled rules also remove scratch folders of
    /// threads without a project (never one holding a git repository).
    pub scratch: bool,
    pub projects: Vec<(ProjectId, ProjectWorktrees)>,
    pub approvals: Vec<LayoutApproval>,
    pub hooks: Vec<HookApproval>,
}

impl WorktreePrefs {
    /// The preferences with every invariant enforced. Idempotent.
    pub fn sanitized(mut self) -> Self {
        self.settled_after_days = self.settled_after_days.min(365);
        let mut projects: Vec<(ProjectId, ProjectWorktrees)> = Vec::new();
        for (project, mut p) in std::mem::take(&mut self.projects) {
            p.branch_prefix = p.branch_prefix.map(|b| crate::threads::branch_prefix(&b));
            p.branch_instructions = p.branch_instructions.map(|b| b.trim().chars().take(crate::threads::MAX_INSTRUCTION_CHARS).collect());
            p.sparse = p.sparse.iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
            p.sparse.truncate(MAX_SPARSE_PATTERNS);
            if let Some(repos) = &mut p.repos {
                for r in repos.iter_mut() {
                    *r = r.trim().trim_matches('/').replace('\\', "/");
                }
                repos.retain(|r| !r.is_empty() && !r.split('/').any(|part| part == ".."));
                repos.sort();
                repos.dedup();
                repos.truncate(MAX_WORKTREE_REPOS);
            }
            projects.retain(|(id, _)| *id != project);
            if !p.is_default() {
                projects.push((project, p));
            }
        }
        projects.sort_by_key(|(p, _)| p.0);
        self.projects = projects;
        let mut approvals: Vec<LayoutApproval> = Vec::new();
        for a in std::mem::take(&mut self.approvals) {
            approvals.retain(|b| !(b.project == a.project && b.kind == a.kind));
            if !a.command.trim().is_empty() {
                approvals.push(a);
            }
        }
        self.approvals = approvals;
        let mut hooks: Vec<HookApproval> = Vec::new();
        for h in std::mem::take(&mut self.hooks) {
            hooks.retain(|g| !(g.repo == h.repo && g.hook == h.hook));
            hooks.push(h);
        }
        self.hooks = hooks;
        self
    }

    /// One project's overrides (defaults when it has none).
    pub fn project(&self, project: Option<ProjectId>) -> ProjectWorktrees {
        project.and_then(|p| self.projects.iter().find(|(id, _)| *id == p)).map(|(_, w)| w.clone()).unwrap_or_default()
    }

    /// Replaces one project's overrides.
    pub fn set_project(&mut self, project: ProjectId, overrides: ProjectWorktrees) {
        self.projects.retain(|(p, _)| *p != project);
        if !overrides.is_default() {
            self.projects.push((project, overrides));
            self.projects.sort_by_key(|(p, _)| p.0);
        }
    }

    /// The cleanup rules for a project: its own, none, or `global`.
    pub fn cleanup_for(&self, project: Option<ProjectId>, global: &WorktreeCleanup) -> Option<WorktreeCleanup> {
        match self.project(project).cleanup {
            CleanupOverride::Inherit => Some(global.clone()),
            CleanupOverride::Off => None,
            CleanupOverride::Custom(rules) => Some(rules),
        }
    }

    /// Whether `command` is approved as `project`'s `kind` command.
    pub fn approved(&self, project: ProjectId, kind: LayoutKind, command: &str) -> bool {
        self.approvals.iter().any(|a| a.project == project && a.kind == kind && a.command == command)
    }

    /// Whether a hook with this digest is approved in `repo`.
    pub fn hook_approved(&self, repo: &str, hook: &str, digest: &str) -> bool {
        self.hooks.iter().any(|h| h.repo == repo && h.hook == hook && h.digest == digest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::ProjectTarget;

    fn target(name: &str) -> ProjectTarget {
        ProjectTarget { name: name.into(), command: format!("run {name}"), ..Default::default() }
    }

    #[test]
    fn a_project_runs_its_own_targets_else_the_defaults() {
        let prefs = ScriptPrefs { defaults: vec![target("Dev")], ..Default::default() }.sanitized();
        let (p, q) = (ProjectId(1), ProjectId(2));
        let own = ProjectConfig { targets: vec![target("Test")], ..Default::default() };
        assert_eq!(prefs.targets(p, None).len(), 1);
        assert_eq!(prefs.targets(p, Some(&ProjectConfig::default()))[0].name, "Dev");
        assert_eq!(prefs.targets(q, Some(&own))[0].name, "Test");
        // An empty list of its own stays empty.
        let mut prefs = ScriptPrefs { own: vec![p], ..prefs };
        assert!(prefs.targets(p, Some(&ProjectConfig::default())).is_empty());
        prefs.set_flags(TargetFlags { project: Some(p), target: "X".into(), run_on_settle: true, ..Default::default() });
        prefs.reset(p);
        assert_eq!(prefs.targets(p, None)[0].name, "Dev");
        assert!(prefs.flags.is_empty(), "its own flags go with the reset");
    }

    #[test]
    fn flags_belong_to_the_list_in_force() {
        let mut prefs = ScriptPrefs { defaults: vec![target("Dev")], ..Default::default() };
        prefs.set_flags(TargetFlags { project: None, target: "Dev".into(), stop_on_settle: true, ..Default::default() });
        let p = ProjectId(3);
        assert!(prefs.flags(p, None, "Dev").stop_on_settle);
        let own = ProjectConfig { targets: vec![target("Dev")], ..Default::default() };
        assert!(!prefs.flags(p, Some(&own), "Dev").stop_on_settle, "a project's own Dev has its own flags");
        prefs.set_flags(TargetFlags { project: None, target: "Dev".into(), ..Default::default() });
        assert!(prefs.flags.is_empty(), "flags at their defaults are not kept");
    }

    #[test]
    fn worktree_prefs_are_sanitized() {
        let p = ProjectId(1);
        let prefs = WorktreePrefs {
            settled_after_days: 9_000,
            projects: vec![
                (p, ProjectWorktrees { branch_prefix: Some(" me ".into()), repos: Some(vec!["b/".into(), "a".into(), "../x".into(), "a".into()]), ..Default::default() }),
                (ProjectId(2), ProjectWorktrees::default()),
            ],
            approvals: vec![
                LayoutApproval { project: p, kind: LayoutKind::Create, command: "old".into(), approved_ms: 1 },
                LayoutApproval { project: p, kind: LayoutKind::Create, command: "new".into(), approved_ms: 2 },
            ],
            ..Default::default()
        }
        .sanitized();
        assert_eq!(prefs.settled_after_days, 365);
        assert_eq!(prefs.projects.len(), 1, "an override at its defaults is not kept");
        let own = prefs.project(Some(p));
        assert_eq!(own.branch_prefix.as_deref(), Some("me/"));
        assert_eq!(own.repos, Some(vec!["a".to_owned(), "b".to_owned()]));
        assert!(prefs.approved(p, LayoutKind::Create, "new"));
        assert!(!prefs.approved(p, LayoutKind::Create, "old"), "a new approval replaces the old");
        assert_eq!(prefs.clone().sanitized(), prefs);
    }

    #[test]
    fn cleanup_follows_inherit_off_or_custom() {
        let global = WorktreeCleanup::default();
        let mut prefs = WorktreePrefs::default();
        let p = ProjectId(4);
        assert_eq!(prefs.cleanup_for(Some(p), &global), Some(global.clone()));
        prefs.set_project(p, ProjectWorktrees { cleanup: CleanupOverride::Off, ..Default::default() });
        assert_eq!(prefs.cleanup_for(Some(p), &global), None);
        let custom = WorktreeCleanup { inactive_days: 3, ..Default::default() };
        prefs.set_project(p, ProjectWorktrees { cleanup: CleanupOverride::Custom(custom.clone()), ..Default::default() });
        assert_eq!(prefs.cleanup_for(Some(p), &global), Some(custom));
        assert_eq!(prefs.cleanup_for(None, &global), Some(global));
    }

    #[test]
    fn submodule_modes_read_as_files_write_them() {
        assert_eq!(Submodules::parse("top-level"), Some(Submodules::TopLevel));
        assert_eq!(Submodules::parse("none"), Some(Submodules::Skip));
        assert_eq!(Submodules::parse(" Recursive "), Some(Submodules::Recursive));
        assert_eq!(Submodules::parse("all"), None);
    }
}
