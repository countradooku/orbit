//! What the review remembers between sheets: each thread's scope (saved
//! with this computer's preferences, so it survives a restart), where the
//! reader was in each scope (for the session), and the review choices kept
//! per computer (whitespace, opening the sheet on its own, pull request
//! links). Also the links in replies that the review or the pull request
//! pages open instead of a browser.

use std::collections::HashMap;

use gpui_kit::{App, Global, SharedString};
use orbit_proto::{DiffScope, ThreadId};
use serde::{Deserialize, Serialize};

/// Threads whose scope is remembered, at most; the oldest go first.
const SAVED_SCOPES: usize = 200;

/// Review choices kept with this computer's preferences
/// (`ShellPrefs::review`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReviewShellPrefs {
    /// New sheets leave out whitespace-only changes.
    pub ignore_whitespace: bool,
    /// After a turn that edited at least [`PROACTIVE_FILES`] files or
    /// [`PROACTIVE_LINES`] lines, the review opens on that turn by itself
    /// (for the thread on screen, when no sheet is open).
    pub proactive: bool,
    /// Pull request links in replies open the pull request beside the
    /// thread, on the part they point at, rather than in the browser (on
    /// unless turned off, as T3 Code does).
    pub prs_in_app: bool,
    /// Each thread's last scope, most recent last.
    pub scopes: Vec<SavedScope>,
}

impl Default for ReviewShellPrefs {
    fn default() -> Self {
        Self { ignore_whitespace: false, proactive: false, prs_in_app: true, scopes: Vec::new() }
    }
}

/// The size of turn that opens the review by itself.
pub const PROACTIVE_FILES: usize = 3;
pub const PROACTIVE_LINES: u32 = 50;

/// Whether a turn that changed `files` is big enough to open the review by
/// itself: [`PROACTIVE_FILES`] files or [`PROACTIVE_LINES`] lines.
pub fn proactive_turn(files: &[orbit_proto::FileChange]) -> bool {
    files.len() >= PROACTIVE_FILES || files.iter().map(|f| f.additions + f.deletions).sum::<u32>() >= PROACTIVE_LINES
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedScope {
    pub thread: u64,
    /// [`scope_key`].
    pub scope: String,
    /// The nested repository shown; empty is the workspace's own.
    #[serde(default)]
    pub repo: String,
}

/// A scope as text: `latest`, `turn:3`, `since:3`, `thread`,
/// `uncommitted`, `branch:main`, `commit:<id>`. `None` (following the
/// latest turn) is `latest`.
pub fn scope_key(scope: Option<&DiffScope>) -> String {
    match scope {
        None => "latest".into(),
        Some(DiffScope::Turn(n)) => format!("turn:{n}"),
        Some(DiffScope::SinceTurn(n)) => format!("since:{n}"),
        Some(DiffScope::Thread) => "thread".into(),
        Some(DiffScope::Uncommitted) => "uncommitted".into(),
        Some(DiffScope::Base(base)) => format!("branch:{base}"),
        Some(DiffScope::Commit(sha)) => format!("commit:{sha}"),
    }
}

/// [`scope_key`] read back: `Some(None)` is "follow the latest turn";
/// `None` is text this version doesn't know.
pub fn parse_scope_key(key: &str) -> Option<Option<DiffScope>> {
    let (kind, arg) = key.split_once(':').unwrap_or((key, ""));
    Some(Some(match kind {
        "latest" => return Some(None),
        "turn" => DiffScope::Turn(arg.parse().ok().filter(|n| *n > 0)?),
        "since" => DiffScope::SinceTurn(arg.parse().ok().filter(|n| *n > 0)?),
        "thread" => DiffScope::Thread,
        "uncommitted" => DiffScope::Uncommitted,
        "branch" if !arg.is_empty() => DiffScope::Base(arg.to_owned()),
        "commit" if !arg.is_empty() => DiffScope::Commit(arg.to_owned()),
        _ => return None,
    }))
}

/// Remembers `thread`'s scope, keeping only threads in `live` (deleted and
/// archived threads are let go) and at most [`SAVED_SCOPES`].
pub fn remember(saved: &mut Vec<SavedScope>, thread: ThreadId, key: String, repo: String, live: impl Fn(u64) -> bool) {
    saved.retain(|s| s.thread != thread.0 && live(s.thread));
    saved.push(SavedScope { thread: thread.0, scope: key, repo });
    let extra = saved.len().saturating_sub(SAVED_SCOPES);
    saved.drain(..extra);
}

/// The scope and repository last shown for `thread`.
pub fn recall(saved: &[SavedScope], thread: ThreadId) -> Option<(Option<DiffScope>, String)> {
    let entry = saved.iter().rev().find(|s| s.thread == thread.0)?;
    Some((parse_scope_key(&entry.scope)?, entry.repo.clone()))
}

/// Where the reader was in each scope of each thread this session: the
/// line under the pointer and the selected file.
#[derive(Default)]
pub struct ScrollMemory {
    places: HashMap<(ThreadId, String), Place>,
}

impl Global for ScrollMemory {}

#[derive(Clone)]
pub struct Place {
    pub line: Option<gpui_kit::component::diff::DiffLinePosition>,
    pub file: Option<SharedString>,
}

impl ScrollMemory {
    pub fn save(cx: &mut App, thread: ThreadId, scope: String, place: Place) {
        cx.default_global::<ScrollMemory>().places.insert((thread, scope), place);
    }

    pub fn get(cx: &App, thread: ThreadId, scope: &str) -> Option<Place> {
        cx.try_global::<ScrollMemory>()?.places.get(&(thread, scope.to_owned())).cloned()
    }
}

/// A link in a reply that Orbit opens itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForgeLink {
    /// A commit on GitHub, GitLab, Gitea or Bitbucket: its id.
    Commit(String),
    /// A pull (merge) request: its number.
    PullRequest(u64),
}

/// What a web link points at on a code host, if it is a commit or a pull
/// request (`…/commit/<id>`, `…/-/commit/<id>`, `…/commits/<id>`,
/// `…/pull/<n>`, `…/pulls/<n>`, `…/-/merge_requests/<n>`,
/// `…/pull-requests/<n>`).
pub fn forge_link(url: &str) -> Option<ForgeLink> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let path = rest.split(['?', '#']).next()?;
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    // host/owner/repo/<kind>/<id>, with GitLab's `-` and nested groups.
    for (i, part) in parts.iter().enumerate().skip(3) {
        let Some(id) = parts.get(i + 1) else { break };
        match *part {
            "commit" | "commits" if id.len() >= 7 && id.len() <= 64 && id.chars().all(|c| c.is_ascii_hexdigit()) => {
                return Some(ForgeLink::Commit(id.to_ascii_lowercase()));
            }
            "pull" | "pulls" | "merge_requests" | "pull-requests" => return id.parse().ok().map(ForgeLink::PullRequest),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_request_links_open_beside_the_thread_unless_turned_off() {
        let fresh: ReviewShellPrefs = serde_json::from_str("{}").unwrap();
        assert!(fresh.prs_in_app, "on for a new install");
        let chosen: ReviewShellPrefs = serde_json::from_str(r#"{"prs_in_app":false}"#).unwrap();
        assert!(!chosen.prs_in_app, "a saved choice stays");
    }

    #[test]
    fn scope_keys_round_trip() {
        for scope in [
            None,
            Some(DiffScope::Turn(3)),
            Some(DiffScope::SinceTurn(2)),
            Some(DiffScope::Thread),
            Some(DiffScope::Uncommitted),
            Some(DiffScope::Base("origin/main".into())),
            Some(DiffScope::Commit("abc1234".into())),
        ] {
            assert_eq!(parse_scope_key(&scope_key(scope.as_ref())), Some(scope));
        }
        assert_eq!(parse_scope_key("turn:0"), None);
        assert_eq!(parse_scope_key("branch:"), None);
        assert_eq!(parse_scope_key("something-new"), None);
    }

    #[test]
    fn saved_scopes_let_go_of_gone_threads_and_keep_the_newest() {
        let mut saved = Vec::new();
        remember(&mut saved, ThreadId(1), "thread".into(), String::new(), |_| true);
        remember(&mut saved, ThreadId(2), "uncommitted".into(), "libs/a".into(), |_| true);
        remember(&mut saved, ThreadId(1), "turn:4".into(), String::new(), |_| true);
        assert_eq!(recall(&saved, ThreadId(1)), Some((Some(DiffScope::Turn(4)), String::new())));
        assert_eq!(recall(&saved, ThreadId(2)), Some((Some(DiffScope::Uncommitted), "libs/a".into())));
        assert_eq!(saved.len(), 2, "one entry per thread");
        // Thread 2 was deleted or archived: the next save drops it.
        remember(&mut saved, ThreadId(3), "latest".into(), String::new(), |t| t != 2);
        assert_eq!(recall(&saved, ThreadId(2)), None);
        assert_eq!(recall(&saved, ThreadId(3)), Some((None, String::new())));
        for t in 0..(SAVED_SCOPES as u64 + 10) {
            remember(&mut saved, ThreadId(100 + t), "thread".into(), String::new(), |_| true);
        }
        assert_eq!(saved.len(), SAVED_SCOPES);
        assert_eq!(recall(&saved, ThreadId(100)), None, "the oldest went");
    }

    #[test]
    fn big_turns_open_the_review() {
        let file = |n: u32| orbit_proto::FileChange {
            path: format!("f{n}"),
            kind: orbit_proto::ChangeKind::Modified,
            additions: n,
            deletions: 0,
        };
        assert!(!proactive_turn(&[]));
        assert!(!proactive_turn(&[file(10), file(20)]));
        assert!(proactive_turn(&[file(1), file(1), file(1)]), "three files");
        assert!(proactive_turn(&[file(30), file(20)]), "fifty lines");
    }

    #[test]
    fn commit_and_pull_request_links() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(forge_link(&format!("https://github.com/o/r/commit/{sha}")), Some(ForgeLink::Commit(sha.into())));
        assert_eq!(forge_link("https://gitlab.com/g/sub/r/-/commit/ABCDEF1#note"), Some(ForgeLink::Commit("abcdef1".into())));
        assert_eq!(forge_link("https://github.com/o/r/pull/12/files"), Some(ForgeLink::PullRequest(12)));
        assert_eq!(forge_link("https://gitlab.com/g/r/-/merge_requests/7"), Some(ForgeLink::PullRequest(7)));
        assert_eq!(forge_link("https://github.com/o/r/blob/main/x.rs"), None);
        assert_eq!(forge_link("https://github.com/o/r/commit/zzz"), None);
        assert_eq!(forge_link("https://github.com/commit/abcdef1"), None, "not under a repository");
        assert_eq!(forge_link("file:///tmp/commit/abcdef1"), None);
    }
}
