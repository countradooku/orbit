//! The project file checked into a repository, as the project's setup
//! reads it: `orbit.toml`, else T3 Code's `t3.json` (so a team switching
//! keeps its configuration without rewriting it).
//!
//! Besides what [`super::import`] applies, the file declares an icon, where
//! new threads work, submodules, a sparse-checkout pattern file,
//! repositories to leave out, a custom worktree layout and actions. A file
//! that can't be read declares nothing: the error goes to the user with a
//! hint to fix its syntax.

use std::path::Path;

use orbit_proto::*;
use serde::Deserialize;

use super::{Merge, OrbitToml, orbit_toml, read};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct LayoutToml {
    create: String,
    remove: Option<String>,
}

/// Files a project is configured by, strongest first: the first one
/// present is the project's checked-in file.
pub(crate) const PROJECT_FILES: [&str; 2] = ["orbit.toml", "t3.json"];


/// What the project's checked-in file declares (`orbit.toml`, else
/// `t3.json`), or why it can't be read. `None` when there is neither.
pub(crate) fn checked_in_file(root: &Path) -> Option<ProjectFile> {
    let (source, text) = PROJECT_FILES.iter().find_map(|name| read(&root.join(name)).map(|text| (*name, text)))?;
    let parsed = match source {
        "orbit.toml" => orbit_toml(&text).and_then(|file| describe_toml(&file)),
        _ => t3_json(&text).map(|file| file.describe()),
    };
    Some(match parsed {
        Ok(file) => ProjectFile { source: source.into(), ..file },
        Err(error) => ProjectFile { source: source.into(), error: Some(error), ..Default::default() },
    })
}

fn parse_mode(value: &str) -> Result<WorkspaceMode, String> {
    match value.trim() {
        "local" => Ok(WorkspaceMode::Local),
        "worktree" => Ok(WorkspaceMode::Worktree),
        other => Err(format!("workspace mode “{other}” is neither “local” nor “worktree”")),
    }
}

fn parse_submodules(value: &str) -> Result<Submodules, String> {
    match value.trim() {
        "recursive" => Ok(Submodules::Recursive),
        "top-level" | "top_level" => Ok(Submodules::TopLevel),
        "none" | "skip" => Ok(Submodules::Skip),
        other => Err(format!("submodules “{other}” is not “recursive”, “top-level” or “none”")),
    }
}

/// A relative path that stays inside the project.
fn inside(path: &str, key: &str) -> Result<String, String> {
    let path = path.trim().replace('\\', "/");
    let path = path.trim_start_matches("./").trim_end_matches('/').to_owned();
    if path.is_empty() || path.starts_with('/') || path.split('/').any(|part| part == "..") || path.contains(':') {
        return Err(format!("{key} “{path}” must be a path inside the project"));
    }
    Ok(path)
}

/// `orbit.toml`'s view as the checked-in file.
fn describe_toml(file: &OrbitToml) -> Result<ProjectFile, String> {
    Ok(ProjectFile {
        icon_path: file.icon_path.as_deref().map(|p| inside(p, "icon_path")).transpose()?,
        workspace_mode: match (&file.workspace_mode, file.worktree()) {
            (Some(mode), _) => Some(parse_mode(mode)?),
            (None, Some(worktree)) => Some(WorkspaceMode::of(worktree)),
            (None, None) => None,
        },
        submodules: file.submodules.as_deref().map(parse_submodules).transpose()?,
        sparse_patterns: file.sparse_patterns.as_deref().map(|p| inside(p, "sparse_patterns")).transpose()?,
        ignore_repositories: file.ignore_repositories.iter().flatten().map(|p| inside(p, "ignore_repositories")).collect::<Result<_, _>>()?,
        worktree_layout: file
            .worktree_layout
            .as_ref()
            .map(|l| WorktreeLayout { create: l.create.trim().to_owned(), remove: l.remove.clone().unwrap_or_default().trim().to_owned() }),
        scripts: file.targets(),
        ..Default::default()
    })
}

/// T3 Code's `t3.json`.
#[derive(Debug, Default)]
pub(crate) struct T3Json {
    icon_path: Option<String>,
    mode: Option<WorkspaceMode>,
    submodules: Option<Submodules>,
    sparse: Option<String>,
    ignore: Vec<String>,
    layout: Option<WorktreeLayout>,
    scripts: Vec<T3Script>,
}

#[derive(Debug, Default)]
struct T3Script {
    name: String,
    command: String,
    icon: String,
    preview_url: String,
    on_create: bool,
}

/// T3 Code reads at most this many actions.
const T3_SCRIPTS: usize = 50;

/// Parses `t3.json`; the error says what is wrong.
pub(crate) fn t3_json(text: &str) -> Result<T3Json, String> {
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
    let value: sonic_rs::Value = sonic_rs::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    let root = value.as_object().ok_or("the file must hold one JSON object")?;
    let string = |key: &str| -> Result<Option<String>, String> {
        match root.get(&key) {
            None => Ok(None),
            Some(v) if v.is_null() => Ok(None),
            Some(v) => v.as_str().map(|s| Some(s.to_owned())).ok_or_else(|| format!("“{key}” must be a string")),
        }
    };
    let mut file = T3Json {
        icon_path: string("iconPath")?.map(|p| inside(&p, "iconPath")).transpose()?,
        mode: string("defaultThreadEnvMode")?.as_deref().map(parse_mode).transpose()?,
        submodules: string("worktreeSubmodules")?.as_deref().map(parse_submodules).transpose()?,
        sparse: string("worktreeSparsePatternsPath")?.map(|p| inside(&p, "worktreeSparsePatternsPath")).transpose()?,
        ..Default::default()
    };
    if let Some(list) = root.get(&"ignoreRepositories") {
        let list = list.as_array().ok_or("“ignoreRepositories” must be a list of paths")?;
        for item in list.iter() {
            let path = item.as_str().ok_or("“ignoreRepositories” must be a list of paths")?;
            file.ignore.push(inside(path, "ignoreRepositories")?);
        }
    }
    if let Some(layout) = root.get(&"worktreeLayout") {
        let layout = layout.as_object().ok_or("“worktreeLayout” must be an object with “create” and “remove”")?;
        let get = |key: &str| layout.get(&key).and_then(|v| v.as_str()).unwrap_or_default().trim().to_owned();
        let create = get("create");
        if create.is_empty() {
            return Err("“worktreeLayout” needs a “create” command".into());
        }
        file.layout = Some(WorktreeLayout { create, remove: get("remove") });
    }
    if let Some(scripts) = root.get(&"scripts") {
        let scripts = scripts.as_array().ok_or("“scripts” must be a list of actions")?;
        for (ix, script) in scripts.iter().enumerate().take(T3_SCRIPTS) {
            let script = script.as_object().ok_or_else(|| format!("action {} must be an object", ix + 1))?;
            let text = |key: &str| script.get(&key).and_then(|v| v.as_str()).unwrap_or_default().trim().to_owned();
            let (name, command) = (text("name"), text("command"));
            if name.is_empty() || command.is_empty() {
                return Err(format!("action {} needs a “name” and a “command”", ix + 1));
            }
            let on_create = script.get(&"runOnWorktreeCreate").and_then(|v| v.as_bool()).unwrap_or(false);
            file.scripts.push(T3Script { name, command, icon: text("icon"), preview_url: text("previewUrl"), on_create });
        }
    }
    Ok(file)
}

impl T3Script {
    fn target(&self) -> ProjectTarget {
        let kind = match self.icon.as_str() {
            "test" => TargetKind::Test,
            "lint" => TargetKind::Lint,
            "build" => TargetKind::Build,
            "play" => TargetKind::Dev,
            "configure" | "debug" => TargetKind::Other,
            _ => TargetKind::guess(&self.name),
        };
        ProjectTarget { name: self.name.clone(), command: self.command.clone(), kind, url: self.preview_url.clone() }
    }
}

impl T3Json {
    fn describe(&self) -> ProjectFile {
        ProjectFile {
            icon_path: self.icon_path.clone(),
            workspace_mode: self.mode,
            submodules: self.submodules,
            sparse_patterns: self.sparse.clone(),
            ignore_repositories: self.ignore.clone(),
            worktree_layout: self.layout.clone(),
            scripts: self.scripts.iter().filter(|s| !s.on_create).map(T3Script::target).collect(),
            ..Default::default()
        }
    }
}

/// `t3.json`'s actions as run targets, those that run on worktree
/// creation joined in order as the setup script, and its workspace mode.
pub(super) fn apply_t3(file: T3Json, merged: &mut Merge) {
    if let Some(mode) = file.mode {
        merged.config.worktree_by_default = Some(mode == WorkspaceMode::Worktree);
    }
    let mut setup: Vec<&str> = Vec::new();
    for script in &file.scripts {
        if script.on_create {
            setup.push(&script.command);
        } else {
            merged.target(script.target(), false);
        }
    }
    // Every action that runs when a worktree is created, in order.
    if !setup.is_empty() && merged.project.scripts.setup.as_deref().is_none_or(|s| s.trim().is_empty()) {
        merged.set_setup(setup.join(" && "), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in list {
            std::fs::write(dir.path().join(path), text).unwrap();
        }
        dir
    }

    const T3: &str = r#"{
      "$schema": "https://t3.codes/schema/t3.json",
      "iconPath": "assets/logo.svg",
      "defaultThreadEnvMode": "worktree",
      "worktreeSubmodules": "top-level",
      "worktreeSparsePatternsPath": ".t3/sparse-checkout",
      "ignoreRepositories": ["vendor/big"],
      "worktreeLayout": {"create": "./scripts/new.sh", "remove": "./scripts/rm.sh"},
      "scripts": [
        {"name": "Setup", "command": "pnpm install", "icon": "configure", "runOnWorktreeCreate": true},
        {"name": "Dev", "command": "pnpm dev", "icon": "play", "previewUrl": "http://localhost:3000"},
        {"name": "Clean", "command": "cargo clean", "icon": "build", "runOnSettle": true}
      ]
    }"#;

    #[test]
    fn t3_json_declares_everything_the_setup_reads() {
        let dir = files(&[("t3.json", T3)]);
        let file = checked_in_file(dir.path()).unwrap();
        assert_eq!(file.source, "t3.json");
        assert_eq!(file.error, None);
        assert_eq!(file.icon_path.as_deref(), Some("assets/logo.svg"));
        assert_eq!(file.workspace_mode, Some(WorkspaceMode::Worktree));
        assert_eq!(file.submodules, Some(Submodules::TopLevel));
        assert_eq!(file.sparse_patterns.as_deref(), Some(".t3/sparse-checkout"));
        assert_eq!(file.ignore_repositories, vec!["vendor/big"]);
        assert_eq!(file.worktree_layout, Some(WorktreeLayout { create: "./scripts/new.sh".into(), remove: "./scripts/rm.sh".into() }));
        let scripts: Vec<(&str, TargetKind, &str)> = file.scripts.iter().map(|s| (s.name.as_str(), s.kind, s.url.as_str())).collect();
        assert_eq!(scripts, vec![("Dev", TargetKind::Dev, "http://localhost:3000"), ("Clean", TargetKind::Build, "")]);
    }

    #[test]
    fn t3_json_imports_as_targets_and_setup() {
        let dir = files(&[("t3.json", T3)]);
        let project = Project { id: ProjectId(1), name: "app".into(), path: String::new(), order: 0, scripts: ProjectScripts::default(), base_branch: None };
        let (project, config, sources) = super::super::import(dir.path(), &project, &ProjectConfig::default());
        assert_eq!(sources, vec!["t3.json"]);
        assert_eq!(project.scripts.setup.as_deref(), Some("pnpm install"));
        assert_eq!(config.worktree_by_default, Some(true));
        assert_eq!(config.targets.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["Dev", "Clean"]);
    }

    #[test]
    fn orbit_toml_wins_and_declares_the_new_keys() {
        let toml = "icon_path = \"public/icon.png\"\nworkspace_mode = \"local\"\nsubmodules = \"none\"\nsparse_patterns = \"sparse.txt\"\nignore_repositories = [\"vendor/x\"]\n[worktree_layout]\ncreate = \"make ws\"\n[[targets]]\nname = \"Dev\"\ncommand = \"make dev\"\n";
        let dir = files(&[("orbit.toml", toml), ("t3.json", T3)]);
        let file = checked_in_file(dir.path()).unwrap();
        assert_eq!(file.source, "orbit.toml");
        assert_eq!(file.workspace_mode, Some(WorkspaceMode::Local));
        assert_eq!(file.submodules, Some(Submodules::Skip));
        assert_eq!(file.icon_path.as_deref(), Some("public/icon.png"));
        assert_eq!(file.ignore_repositories, vec!["vendor/x"]);
        assert_eq!(file.worktree_layout.unwrap().create, "make ws");
        assert_eq!(file.scripts.len(), 1);
    }

    #[test]
    fn a_broken_file_is_reported_and_declares_nothing() {
        let dir = files(&[("t3.json", "{\"iconPath\": \"logo.svg\", \"scripts\": [}")]);
        let file = checked_in_file(dir.path()).unwrap();
        assert!(file.error.as_deref().is_some_and(|e| e.contains("not valid JSON")), "{:?}", file.error);
        assert_eq!((file.icon_path, file.scripts.len()), (None, 0));
        let dir = files(&[("t3.json", "{\"scripts\": [{\"name\": \"Dev\"}]}")]);
        assert!(checked_in_file(dir.path()).unwrap().error.unwrap().contains("needs a “name” and a “command”"));
        let dir = files(&[("orbit.toml", "icon_path = \"../outside.png\"\n")]);
        assert!(checked_in_file(dir.path()).unwrap().error.unwrap().contains("inside the project"));
        let dir = files(&[("orbit.toml", "submodules = \"some\"\n")]);
        assert!(checked_in_file(dir.path()).unwrap().error.unwrap().contains("submodules"));
        assert!(checked_in_file(files(&[]).path()).is_none());
    }
}
