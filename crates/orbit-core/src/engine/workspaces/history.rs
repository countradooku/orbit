//! Repositories other agents worked in, found in their session history:
//! what the welcome page offers to add as projects.
//!
//! Only reads, and only the start of each transcript (where every agent
//! writes the folder it ran in):
//!
//! * **Claude Code**: `$CLAUDE_CONFIG_DIR/projects/<folder>/<session>.jsonl`
//!   (`~/.claude` by default); entries carry `cwd`.
//! * **Codex**: `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-*.jsonl` (`~/.codex`
//!   by default); the `session_meta` entry's `payload.cwd`.
//! * **Pi**: `$PI_CODING_AGENT_DIR/sessions/<folder>/*.jsonl`
//!   (`~/.pi/agent` by default); the `session` header's `cwd`.
//!
//! Sessions older than a month are ignored. A folder inside a repository
//! counts as the repository; a worktree counts as its main checkout.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use orbit_proto::{FoundRepo, ProviderKind};

/// Sessions older than this are not "active".
const RECENT: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Bytes read from the start of a transcript.
const HEAD_BYTES: usize = 32 * 1024;
/// Transcripts looked at per agent, newest first.
const MAX_FILES: usize = 2_000;

/// Where each agent keeps its sessions on this computer.
pub(crate) struct HistoryDirs {
    pub(crate) claude: Option<PathBuf>,
    pub(crate) codex: Option<PathBuf>,
    pub(crate) pi: Option<PathBuf>,
}

impl HistoryDirs {
    /// From the environment, else the agents' defaults under `home`.
    pub(crate) fn from_env(home: Option<&Path>) -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        Self {
            claude: var("CLAUDE_CONFIG_DIR").or_else(|| home.map(|h| h.join(".claude"))).map(|d| d.join("projects")),
            codex: var("CODEX_HOME").or_else(|| home.map(|h| h.join(".codex"))).map(|d| d.join("sessions")),
            pi: var("PI_CODING_AGENT_DIR").or_else(|| home.map(|h| h.join(".pi").join("agent"))).map(|d| d.join("sessions")),
        }
    }
}

/// The repositories the agents worked in lately, newest first, leaving
/// out `known` (folders that are projects already).
pub(crate) fn find_repos(dirs: &HistoryDirs, known: &[PathBuf], now: SystemTime) -> Vec<FoundRepo> {
    let mut found: HashMap<PathBuf, FoundRepo> = HashMap::new();
    let sources = [(ProviderKind::Claude, &dirs.claude, 1usize), (ProviderKind::Codex, &dirs.codex, 3), (ProviderKind::Pi, &dirs.pi, 1)];
    let mut roots: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    for (kind, dir, depth) in sources {
        let Some(dir) = dir else { continue };
        for (file, modified) in transcripts(dir, depth, now) {
            let Some(cwd) = read_cwd(&file) else { continue };
            let root = roots.entry(cwd.clone()).or_insert_with(|| repo_root(&cwd)).clone();
            let Some(root) = root else { continue };
            if known.iter().any(|k| same_folder(k, &root)) {
                continue;
            }
            let ms = modified.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
            let entry = found.entry(root.clone()).or_insert_with(|| FoundRepo {
                path: root.display().to_string(),
                name: root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned()),
                ..Default::default()
            });
            entry.sessions += 1;
            entry.last_ms = entry.last_ms.max(ms);
            if !entry.agents.contains(&kind) {
                entry.agents.push(kind);
            }
        }
    }
    let mut repos: Vec<FoundRepo> = found.into_values().collect();
    repos.sort_by(|a, b| b.last_ms.cmp(&a.last_ms).then_with(|| a.name.cmp(&b.name)));
    repos
}

/// `.jsonl` files up to `depth` folders below `dir` written in the last
/// month, newest first.
pub(super) fn transcripts(dir: &Path, depth: usize, now: SystemTime) -> Vec<(PathBuf, SystemTime)> {
    let mut files = Vec::new();
    let mut stack = vec![(dir.to_owned(), 0usize)];
    while let Some((folder, level)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() && level < depth {
                stack.push((path, level + 1));
            } else if kind.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
                let Some(modified) = entry.metadata().and_then(|m| m.modified()).ok() else { continue };
                if now.duration_since(modified).is_ok_and(|age| age <= RECENT) || modified > now {
                    files.push((path, modified));
                }
            }
        }
    }
    files.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
    files.truncate(MAX_FILES);
    files
}

/// The folder a transcript's session ran in.
fn read_cwd(file: &Path) -> Option<PathBuf> {
    let mut head = Vec::with_capacity(HEAD_BYTES);
    std::fs::File::open(file).ok()?.take(HEAD_BYTES as u64).read_to_end(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head);
    text.lines().find_map(cwd_of_line)
}

/// `cwd` (Claude Code, Pi) or `payload.cwd` (Codex) of one JSON line.
fn cwd_of_line(line: &str) -> Option<PathBuf> {
    let line = line.trim();
    if !line.starts_with('{') || !line.contains("cwd") {
        return None;
    }
    let value: sonic_rs::Value = sonic_rs::from_str(line).ok()?;
    use sonic_rs::JsonValueTrait as _;
    let cwd = value.get("cwd").and_then(|v| v.as_str()).or_else(|| value.get("payload")?.get("cwd")?.as_str())?;
    let path = PathBuf::from(cwd);
    path.is_absolute().then_some(path)
}

/// The main checkout of the repository holding `folder`, if any.
pub(super) fn repo_root(folder: &Path) -> Option<PathBuf> {
    let mut dir = Some(folder);
    while let Some(current) = dir {
        let dotgit = current.join(".git");
        if dotgit.is_dir() {
            return Some(current.to_owned());
        }
        if dotgit.is_file() {
            // A worktree: `gitdir: <main>/.git/worktrees/<name>`.
            let text = std::fs::read_to_string(&dotgit).ok()?;
            let gitdir = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
            let main = gitdir.parent()?.parent()?;
            return if main.file_name().is_some_and(|n| n == ".git") { main.parent().map(Path::to_owned) } else { Some(current.to_owned()) };
        }
        dir = current.parent();
    }
    None
}

pub(super) fn same_folder(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| super::super::orchestrator::dunce_canonical(p).unwrap_or_else(|_| p.to_owned());
    a == b || canon(a) == canon(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn each_agents_history_points_at_its_repositories() {
        let home = tempfile::tempdir().unwrap();
        let repos = tempfile::tempdir().unwrap();
        let (alpha, beta, gamma) = (repos.path().join("alpha"), repos.path().join("beta"), repos.path().join("gamma"));
        for repo in [&alpha, &beta, &gamma] {
            std::fs::create_dir_all(repo.join(".git")).unwrap();
        }
        // A worktree of alpha counts as alpha.
        let tree = repos.path().join("trees").join("alpha-topic");
        write(&tree.join(".git"), &format!("gitdir: {}\n", alpha.join(".git").join("worktrees").join("topic").display()));
        std::fs::create_dir_all(alpha.join("src")).unwrap();
        let json = |p: &Path| p.display().to_string().replace('\\', "\\\\");
        let claude = home.path().join(".claude").join("projects");
        write(
            &claude.join("-alpha").join("s1.jsonl"),
            &format!("{{\"type\":\"summary\"}}\n{{\"type\":\"user\",\"cwd\":\"{}\"}}\n", json(&alpha.join("src"))),
        );
        write(&claude.join("-tree").join("s2.jsonl"), &format!("{{\"cwd\":\"{}\"}}\n", json(&tree)));
        write(&claude.join("-gone").join("s3.jsonl"), "{\"cwd\":\"/no/such/folder/anywhere\"}\n");
        let codex = home.path().join(".codex").join("sessions").join("2026").join("11").join("29");
        write(
            &codex.join("rollout-1.jsonl"),
            &format!("{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"{}\"}}}}\n", json(&beta)),
        );
        let pi = home.path().join(".pi").join("agent").join("sessions").join("--gamma--");
        write(&pi.join("x.jsonl"), &format!("{{\"type\":\"session\",\"cwd\":\"{}\"}}\n", json(&gamma)));

        let dirs = HistoryDirs {
            claude: Some(claude),
            codex: Some(home.path().join(".codex").join("sessions")),
            pi: Some(home.path().join(".pi").join("agent").join("sessions")),
        };
        let found = find_repos(&dirs, std::slice::from_ref(&gamma), SystemTime::now());
        let mut names: Vec<(&str, u32, &[ProviderKind])> = found.iter().map(|r| (r.name.as_str(), r.sessions, r.agents.as_slice())).collect();
        names.sort_by_key(|(n, _, _)| *n);
        assert_eq!(names, vec![("alpha", 2, &[ProviderKind::Claude][..]), ("beta", 1, &[ProviderKind::Codex][..])]);

        // Nothing in the last month: nothing found.
        let later = SystemTime::now() + Duration::from_secs(60 * 24 * 60 * 60);
        assert!(find_repos(&dirs, &[], later).is_empty());
    }
}
