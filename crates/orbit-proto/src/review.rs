//! The review sheet's requests: diffs with options (whitespace, a nested
//! repository), the commits a branch adds, and acting on a nested
//! repository's changes. Carried by `Command::Review`; none of these types
//! are logged.
//!
//! A thread's workspace can hold other git repositories inside it (a
//! vendored library, a monorepo of checkouts). Each is snapshotted as its
//! own scope at every checkpoint, so a turn's diff, a revert and a restore
//! cover them too. `repo` names one by its path relative to the
//! workspace's top level; `""` is the workspace's own repository.

use bitcode::{Decode, Encode};

use crate::ids::*;
use crate::wire::DiffScope;

/// The most patch text a diff reply carries. A larger diff stops at the
/// last whole file that fits and ends with [`DIFF_TRUNCATED`], so a huge
/// change (a vendored dependency, generated files) can't exhaust memory or
/// exceed a frame ([`crate::MAX_FRAME`]).
pub const DIFF_LIMIT_BYTES: usize = 32 * 1024 * 1024;

/// The line that ends a patch cut at [`DIFF_LIMIT_BYTES`].
pub const DIFF_TRUNCATED: &str = "[truncated]";

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ReviewCommand {
    /// A scope's diff with options. Replies [`ReviewReply::Diff`].
    Diff(DiffRequest),
    /// The commits HEAD has that `base` (the project's base branch when
    /// `None`) does not, newest first, at most `limit` (0: 200), for the
    /// review's commit scope. Replies [`ReviewReply::Commits`].
    Commits { thread: ThreadId, base: Option<String>, limit: u32 },
    /// Reverse-applies a patch in one of the workspace's repositories, as
    /// `Command::RevertPatch` does in its own.
    RevertPatch { thread: ThreadId, repo: String, patch: String },
    /// One file's diff with `context` lines around each change, as
    /// `GitCommand::FileContext`, in a nested repository and with the
    /// whitespace option. Replies `Reply::Diff`.
    FileContext { thread: ThreadId, scope: DiffScope, repo: String, path: String, context: u32, ignore_whitespace: bool },
}

/// What [`ReviewCommand::Diff`] asks for.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct DiffRequest {
    pub thread: ThreadId,
    pub scope: DiffScope,
    /// Leave out changes that only add, remove or re-indent whitespace
    /// (`git diff -w`).
    pub ignore_whitespace: bool,
    /// The repository, relative to the workspace's top level; `""` is the
    /// workspace's own.
    pub repo: String,
}

impl DiffRequest {
    pub fn new(thread: ThreadId, scope: DiffScope) -> Self {
        Self { thread, scope, ignore_whitespace: false, repo: String::new() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ReviewReply {
    Diff(ReviewDiff),
    Commits(CommitList),
}

/// A diff and what the review says around it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ReviewDiff {
    /// The patch, cut at [`DIFF_LIMIT_BYTES`] when `truncated`.
    pub patch: String,
    /// The nested repositories the workspace tracks, by relative path
    /// (the workspace's own is not listed). Empty for a single repository.
    pub repos: Vec<String>,
    /// The patch stops before the end of the diff ([`DIFF_TRUNCATED`]).
    pub truncated: bool,
    /// Files a turn's diff leaves out because a pull, merge or rebase
    /// during the turn brought them in rather than the agent writing them.
    pub left_out: Vec<String>,
}

/// Commits for the review's commit scope.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct CommitList {
    pub commits: Vec<CommitInfo>,
    /// There are more than were listed.
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct CommitInfo {
    /// The full commit id.
    pub sha: String,
    pub subject: String,
    /// Commit time, Unix ms.
    pub time_ms: u64,
    /// A merge commit; its diff is against its first parent.
    pub merge: bool,
}

impl CommitInfo {
    /// The abbreviated id the review shows.
    pub fn short(&self) -> &str {
        &self.sha[..self.sha.len().min(7)]
    }
}

/// `patch` cut to at most `limit` bytes at a file boundary, with
/// [`DIFF_TRUNCATED`] on its own line when anything was left out. Returns
/// the text and whether it was cut.
pub fn limit_patch(files: &[&str], limit: usize) -> (String, bool) {
    let total: usize = files.iter().map(|f| f.len()).sum();
    if total <= limit {
        return (files.concat(), false);
    }
    let room = limit.saturating_sub(DIFF_TRUNCATED.len() + 2);
    let mut out = String::with_capacity(room.min(total) + DIFF_TRUNCATED.len() + 2);
    for file in files {
        if out.len() + file.len() > room {
            break;
        }
        out.push_str(file);
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(DIFF_TRUNCATED);
    out.push('\n');
    (out, true)
}

/// Whether a patch from a diff reply was cut ([`limit_patch`]).
pub fn patch_truncated(patch: &str) -> bool {
    patch.trim_end().lines().last() == Some(DIFF_TRUNCATED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};
    use crate::wire::{Command, Reply};

    const A: &str = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n";
    const B: &str = "diff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -1 +1 @@\n-p\n+q\n";

    #[test]
    fn review_messages_round_trip() {
        let mut req = DiffRequest::new(ThreadId(4), DiffScope::Commit("abc".into()));
        req.ignore_whitespace = true;
        req.repo = "libs/inner".into();
        let cmd = Command::Review(Box::new(ReviewCommand::Diff(req)));
        assert_eq!(decode::<Command>(&encode(&cmd)).unwrap(), cmd);
        let reply = Reply::Review(Box::new(ReviewReply::Commits(CommitList {
            commits: vec![CommitInfo { sha: "abcdef0123".into(), subject: "Fix".into(), time_ms: 5, merge: true }],
            truncated: false,
        })));
        assert_eq!(decode::<Reply>(&encode(&reply)).unwrap(), reply);
    }

    #[test]
    fn a_small_patch_is_whole_and_a_large_one_ends_at_a_file_with_the_marker() {
        assert_eq!(limit_patch(&[A, B], 1 << 20), (format!("{A}{B}"), false));
        let (cut, truncated) = limit_patch(&[A, B], A.len() + DIFF_TRUNCATED.len() + 2);
        assert!(truncated);
        assert_eq!(cut, format!("{A}{DIFF_TRUNCATED}\n"));
        assert!(patch_truncated(&cut));
        assert!(!patch_truncated(A));
        // The parser keeps the whole files and ignores the marker.
        let files = crate::diff::parse(&cut);
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].additions, files[0].deletions), (1, 1));
        assert_eq!(limit_patch(&[A], 4).0, format!("{DIFF_TRUNCATED}\n"));
    }

    #[test]
    fn short_ids() {
        let c = CommitInfo { sha: "0123456789".into(), ..Default::default() };
        assert_eq!(c.short(), "0123456");
    }
}
