//! Projects that come from somewhere else: a clone of a URL, of
//! `owner/name` or of a repository picked from the user's forge; a new
//! private repository created on the forge and cloned ("Create & Clone");
//! and the ignored files (`.env` and friends) that go with a project to
//! another machine.
//!
//! Everything on the forge goes through the user's own `gh` or `glab`, so
//! Orbit holds no token of its own and asks for nothing more than they
//! have. A remote is tried over SSH first and over HTTPS when SSH fails.

use std::path::{Path, PathBuf};

use orbit_proto::*;
use tokio::process::Command as Process;

use super::super::orchestrator::{Orchestrator, Outcome};
use super::access::parent_folder;

/// The repository's folder name a clone of `source` gets.
pub(crate) fn repo_name(source: &str) -> Option<String> {
    if let Some(remote) = parse_remote(source) {
        return Some(remote.name);
    }
    let trimmed = source.trim().trim_end_matches(['/', '\\']);
    let last = trimmed.rsplit(['/', '\\']).next()?;
    let last = last.strip_suffix(".git").unwrap_or(last);
    (!last.is_empty()).then(|| last.to_owned())
}

/// What `git clone` is given for `source`, in order: SSH then HTTPS for a
/// remote written either way (or as `owner/name`), else `source` itself.
pub(crate) fn clone_urls(source: &str) -> Vec<String> {
    let source = source.trim();
    let Some(remote) = parse_remote(source) else { return vec![source.to_owned()] };
    let path = if remote.owner.is_empty() { remote.name.clone() } else { format!("{}/{}", remote.owner, remote.name) };
    let ssh = format!("git@{}:{path}.git", remote.host);
    let https = format!("https://{}/{path}.git", remote.host);
    let written_https = source.starts_with("https://") || source.starts_with("http://");
    let mut urls = if written_https { vec![source.to_owned(), ssh] } else { vec![ssh, https] };
    // Keep what the user wrote first when it is neither of the two forms.
    if !urls.iter().any(|u| u == source) && (source.contains("://") || source.contains('@')) {
        urls.insert(0, source.to_owned());
    }
    urls.dedup();
    urls
}

/// A path inside a checkout, from another machine: relative, `/`-separated,
/// never leaving it.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let path = path.replace('\\', "/");
    if path.is_empty() || path.starts_with('/') || path.contains(':') || path.split('/').any(|p| p == ".." || p.is_empty() || p == ".git") {
        return None;
    }
    Some(path.split('/').collect())
}

/// Writes copied files into a fresh checkout; files that would leave it or
/// that the clone already has are skipped. How many were written.
pub(crate) fn write_files(root: &Path, files: &[CopiedFile]) -> usize {
    let mut written = 0;
    for file in files.iter().take(MAX_COPIED_FILES) {
        let Some(rel) = safe_relative(&file.path) else { continue };
        let target = root.join(rel);
        if target.exists() || file.data.len() as u64 > MAX_COPIED_FILE {
            continue;
        }
        if let Some(parent) = target.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            continue;
        }
        if std::fs::write(&target, &file.data).is_ok() {
            written += 1;
        }
    }
    written
}

/// Runs the forge's CLI; its output, or what it said on failure.
async fn run_cli(program: &Path, args: &[String], cwd: &Path) -> Result<String, String> {
    let name = program.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut command = Process::new(program);
    command.args(args).current_dir(cwd).env("GH_PROMPT_DISABLED", "1").env("NO_COLOR", "1").kill_on_drop(true);
    command.stdin(std::process::Stdio::null());
    let out = command.output().await.map_err(|e| format!("Couldn’t run {name}: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    let said = if said.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_owned() } else { said };
    Err(format!("{name} {}: {said}", args.first().map(String::as_str).unwrap_or_default()))
}

/// The user's repositories from `gh repo list --json` or GitLab's projects
/// API, newest first, those matching `query` (case-insensitive) only.
pub(crate) fn parse_remote_repos(forge: ForgeKind, json: &str, query: &str) -> Vec<RemoteRepo> {
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
    let Ok(value) = sonic_rs::from_str::<sonic_rs::Value>(json) else { return Vec::new() };
    let Some(items) = value.as_array() else { return Vec::new() };
    let text = |item: &sonic_rs::Value, key: &str| item.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let mut repos: Vec<RemoteRepo> = items
        .iter()
        .map(|item| match forge {
            ForgeKind::GitLab => RemoteRepo {
                name: text(item, "path_with_namespace"),
                description: text(item, "description"),
                private: text(item, "visibility") != "public",
                url: text(item, "ssh_url_to_repo"),
                updated_ms: parse_time(&text(item, "last_activity_at")),
            },
            _ => RemoteRepo {
                name: text(item, "nameWithOwner"),
                description: text(item, "description"),
                private: item.get("isPrivate").and_then(|v| v.as_bool()).unwrap_or(false),
                url: text(item, "url"),
                updated_ms: parse_time(&text(item, "updatedAt")),
            },
        })
        .filter(|r| !r.name.is_empty())
        .collect();
    let query = query.trim().to_lowercase();
    if !query.is_empty() {
        repos.retain(|r| r.name.to_lowercase().contains(&query) || r.description.to_lowercase().contains(&query));
    }
    repos.sort_by_key(|r| std::cmp::Reverse(r.updated_ms));
    repos
}

fn parse_time(text: &str) -> u64 {
    text.parse::<jiff::Timestamp>().map(|t| t.as_millisecond().max(0) as u64).unwrap_or(0)
}

impl Orchestrator {
    /// `WorkspaceCommand::Clone`.
    pub(crate) fn clone_project(&mut self, source: String, parent: String, name: String, files: Vec<CopiedFile>) -> Outcome {
        let source = source.trim().to_owned();
        if source.is_empty() {
            return Outcome::Ready(Err("Enter a repository to clone: a URL, owner/name, or a folder.".into()));
        }
        let name = match name.trim() {
            "" => match repo_name(&source) {
                Some(name) => name,
                None => return Outcome::Ready(Err(format!("Couldn’t tell the repository’s name from “{source}”: give the folder a name."))),
            },
            name => name.to_owned(),
        };
        if let Some(problem) = new_project_name_error(&name) {
            return Outcome::Ready(Err(problem.into()));
        }
        let parent = match parent_folder(&parent) {
            Ok(parent) => parent,
            Err(problem) => return Outcome::Ready(Err(problem)),
        };
        let dest = parent.join(&name);
        if dest.exists() && std::fs::read_dir(&dest).map(|mut d| d.next().is_some()).unwrap_or(true) {
            return Outcome::Ready(Err(format!("“{}” already exists. Pick another folder name.", dest.display())));
        }
        let (git, tx) = (self.git.clone(), self.internal_tx.clone());
        Outcome::Deferred(Box::pin(async move {
            std::fs::create_dir_all(&parent).map_err(|e| format!("Couldn’t make “{}”: {e}", parent.display()))?;
            let mut problems = Vec::new();
            let mut cloned = false;
            for url in clone_urls(&source) {
                let target = dest.display().to_string();
                match git.git(&parent, ["clone", "--quiet", "--", url.as_str(), target.as_str()]).await {
                    Ok(_) => {
                        cloned = true;
                        break;
                    }
                    Err(e) => {
                        problems.push(format!("{url}: {e}"));
                        // A failed attempt leaves nothing for the next one.
                        let _ = std::fs::remove_dir_all(&dest);
                    }
                }
            }
            if !cloned {
                return Err(format!("Couldn’t clone {source}. {}", problems.join(" · ")));
            }
            write_files(&dest, &files);
            let path = dest.display().to_string();
            super::super::forge::on_engine(&tx, move |o| o.add_project(&path)).await
        }))
    }

    /// `WorkspaceCommand::CreateRepo`: `gh repo create` (or `glab`), then
    /// a clone through the same CLI, so its protocol and sign-in apply.
    pub(crate) fn create_repo(&mut self, forge: ForgeKind, name: String, public: bool, parent: String) -> Outcome {
        let name = name.trim().trim_matches('/').to_owned();
        let folder = name.rsplit('/').next().unwrap_or_default().to_owned();
        if let Some(problem) = new_project_name_error(&folder) {
            return Outcome::Ready(Err(problem.into()));
        }
        let program = match self.forge_config().program(forge) {
            Ok(program) => program,
            Err(e) => return Outcome::Ready(Err(e.to_string())),
        };
        let parent = match parent_folder(&parent) {
            Ok(parent) => parent,
            Err(problem) => return Outcome::Ready(Err(problem)),
        };
        let dest = parent.join(&folder);
        if dest.exists() {
            return Outcome::Ready(Err(format!("“{}” already exists. Pick another name.", dest.display())));
        }
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            std::fs::create_dir_all(&parent).map_err(|e| format!("Couldn’t make “{}”: {e}", parent.display()))?;
            let visibility = if public { "--public" } else { "--private" };
            let create: Vec<String> = match forge {
                ForgeKind::GitLab => vec!["repo".into(), "create".into(), name.clone(), visibility.into(), "--defaultBranch".into(), "main".into()],
                _ => vec!["repo".into(), "create".into(), name.clone(), visibility.into()],
            };
            run_cli(&program, &create, &parent).await?;
            let clone = vec!["repo".into(), "clone".into(), name.clone(), dest.display().to_string()];
            run_cli(&program, &clone, &parent)
                .await
                .map_err(|e| format!("The repository was created on {}, but cloning it failed: {e}", forge.label()))?;
            let path = dest.display().to_string();
            super::super::forge::on_engine(&tx, move |o| o.add_project(&path)).await
        }))
    }

    /// `WorkspaceCommand::RemoteRepos`.
    pub(crate) fn remote_repos(&mut self, forge: ForgeKind, query: String) -> Outcome {
        let program = match self.forge_config().program(forge) {
            Ok(program) => program,
            Err(e) => return Outcome::Ready(Err(e.to_string())),
        };
        let cwd = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
        Outcome::Deferred(Box::pin(async move {
            let args: Vec<String> = match forge {
                ForgeKind::GitLab => {
                    vec!["api".into(), "projects?membership=true&per_page=100&order_by=last_activity_at".into()]
                }
                _ => "repo list --limit 100 --json nameWithOwner,description,isPrivate,url,updatedAt".split(' ').map(str::to_owned).collect(),
            };
            let json = run_cli(&program, &args, &cwd).await?;
            Ok(Reply::Workspace(WorkspaceReply::RemoteRepos(parse_remote_repos(forge, &json, &query))))
        }))
    }

    /// `WorkspaceCommand::IgnoredFiles`: what `git ls-files` lists as
    /// ignored, ignored folders (`node_modules/`) left out whole.
    pub(crate) fn ignored_files(&mut self, project: ProjectId) -> Outcome {
        let Some(root) = self.store.project(project).map(|p| PathBuf::from(&p.path)) else {
            return Outcome::Ready(Err("That project no longer exists.".into()));
        };
        let git = self.git.clone();
        Outcome::Deferred(Box::pin(async move {
            let listed = git
                .git(&root, ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory"])
                .await
                .map_err(|e| format!("Couldn’t list the ignored files: {e}"))?;
            let paths: Vec<String> = listed
                .split(|b| *b == 0)
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .filter(|p| !p.is_empty() && !p.ends_with('/'))
                .collect();
            let files = tokio::task::spawn_blocking(move || read_copied(&root, &paths)).await.map_err(|e| e.to_string())?;
            Ok(Reply::Workspace(WorkspaceReply::IgnoredFiles(files)))
        }))
    }
}

/// The listed files that are small enough, at most [`MAX_COPIED_FILES`].
pub(crate) fn read_copied(root: &Path, paths: &[String]) -> Vec<CopiedFile> {
    let mut files = Vec::new();
    for path in paths {
        if files.len() >= MAX_COPIED_FILES {
            break;
        }
        let Some(rel) = safe_relative(path) else { continue };
        let full = root.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&full) else { continue };
        if !meta.is_file() || meta.len() > MAX_COPIED_FILE {
            continue;
        }
        if let Ok(data) = std::fs::read(&full) {
            files.push(CopiedFile { path: path.replace('\\', "/"), data });
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_clone_over_ssh_then_https() {
        assert_eq!(clone_urls("o/app"), vec!["git@github.com:o/app.git", "https://github.com/o/app.git"]);
        assert_eq!(clone_urls("https://gitlab.com/g/app"), vec!["https://gitlab.com/g/app", "git@gitlab.com:g/app.git"]);
        assert_eq!(clone_urls("git@github.com:o/app.git"), vec!["git@github.com:o/app.git", "https://github.com/o/app.git"]);
        assert_eq!(clone_urls("/srv/repos/app.git"), vec!["/srv/repos/app.git"]);
        assert_eq!(repo_name("o/app").as_deref(), Some("app"));
        assert_eq!(repo_name("/srv/repos/app.git").as_deref(), Some("app"));
        assert_eq!(repo_name("https://github.com/o/app.git").as_deref(), Some("app"));
    }

    #[test]
    fn copied_files_never_leave_the_checkout_and_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("kept.txt"), "mine").unwrap();
        let file = |path: &str| CopiedFile { path: path.into(), data: b"x".to_vec() };
        let written = write_files(dir.path(), &[file(".env"), file("config/local.json"), file("../escape"), file("/abs"), file(".git/config"), file("kept.txt")]);
        assert_eq!(written, 2);
        assert!(dir.path().join("config/local.json").is_file());
        assert_eq!(std::fs::read_to_string(dir.path().join("kept.txt")).unwrap(), "mine");
        assert!(!dir.path().parent().unwrap().join("escape").exists());
    }

    #[test]
    fn at_most_two_hundred_small_files_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for i in 0..250 {
            std::fs::write(dir.path().join(format!("f{i}")), "x").unwrap();
            paths.push(format!("f{i}"));
        }
        std::fs::write(dir.path().join("big"), vec![0u8; MAX_COPIED_FILE as usize + 1]).unwrap();
        paths.insert(0, "big".into());
        let files = read_copied(dir.path(), &paths);
        assert_eq!(files.len(), MAX_COPIED_FILES);
        assert_eq!(files[0].path, "f0", "too large to copy");
    }

    #[test]
    fn forge_listings_parse_newest_first_and_filter() {
        let gh = r#"[{"nameWithOwner":"me/old","description":"","isPrivate":false,"url":"https://github.com/me/old","updatedAt":"2024-01-01T00:00:00Z"},
                     {"nameWithOwner":"me/shop","description":"Store front","isPrivate":true,"url":"https://github.com/me/shop","updatedAt":"2026-01-01T00:00:00Z"}]"#;
        let repos = parse_remote_repos(ForgeKind::GitHub, gh, "");
        assert_eq!(repos.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["me/shop", "me/old"]);
        assert!(repos[0].private);
        assert_eq!(parse_remote_repos(ForgeKind::GitHub, gh, "STORE").len(), 1);
        let gl = r#"[{"path_with_namespace":"g/app","description":null,"visibility":"private","ssh_url_to_repo":"git@gitlab.com:g/app.git","last_activity_at":"2026-02-01T10:00:00.000Z"}]"#;
        let repos = parse_remote_repos(ForgeKind::GitLab, gl, "");
        assert_eq!((repos[0].name.as_str(), repos[0].url.as_str(), repos[0].private), ("g/app", "git@gitlab.com:g/app.git", true));
        assert!(parse_remote_repos(ForgeKind::GitHub, "not json", "").is_empty());
    }
}
