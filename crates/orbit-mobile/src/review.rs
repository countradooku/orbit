//! Diffs and review on the phone: a thread's changes (the whole thread,
//! uncommitted, one turn, or against a base) read from the host's review
//! command and parsed with the shared diff model (`orbit_proto::diff`),
//! the same as the desktop's review.
//!
//! The parsed diff stays in the core; the app reads it as flat rows (a
//! file's heading, a hunk's heading, then its lines) by window, so a
//! 200k-line diff costs the parsed patch and a 12-byte index entry per
//! row, never a view per line. Files and hunks revert through the host
//! (`git apply -R` of the file's or the hunk's patch), and comments go to
//! the agent as one message, in the desktop review's words.

use std::collections::HashMap;

use orbit_proto::diff::{self, FileDiff, FileDiffKind, LineKind};
use orbit_proto::{Command, DiffScope, Reply, ThreadId};

use crate::core::OrbitCore;
use crate::model::MobileError;

/// Which changes to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewScope {
    /// Everything since the thread started.
    Thread,
    /// The working tree's uncommitted changes.
    Uncommitted,
    /// One turn.
    Turn(u32),
    /// Against a branch or commit.
    Base(String),
}

impl ReviewScope {
    fn wire(&self) -> DiffScope {
        match self {
            ReviewScope::Thread => DiffScope::Thread,
            ReviewScope::Uncommitted => DiffScope::Uncommitted,
            ReviewScope::Turn(turn) => DiffScope::Turn(*turn),
            ReviewScope::Base(base) => DiffScope::Base(base.clone()),
        }
    }

    pub fn label(&self) -> String {
        match self {
            ReviewScope::Thread => "This thread".into(),
            ReviewScope::Uncommitted => "Uncommitted".into(),
            ReviewScope::Turn(turn) => format!("Turn {turn}"),
            ReviewScope::Base(base) => format!("Against {base}"),
        }
    }
}

/// One file of a diff, for the list of files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFileRow {
    pub index: u32,
    pub path: String,
    /// A rename's old path.
    pub old_path: Option<String>,
    /// "Added", "Deleted", "Modified", "Renamed", "Copied".
    pub kind: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub hunks: u32,
    /// The first row of this file in [`OrbitCore::diff_rows`].
    pub first_row: u32,
}

/// What a diff holds, once read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSummary {
    pub thread: u64,
    pub scope: ReviewScope,
    pub files: Vec<DiffFileRow>,
    pub additions: u32,
    pub deletions: u32,
    /// How many rows [`OrbitCore::diff_rows`] has.
    pub rows: u32,
    /// The host cut the patch: the diff is longer than this.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffRowKind {
    /// A file's heading.
    File,
    /// A hunk's heading.
    Hunk,
    Context,
    Added,
    Removed,
    /// "No newline at end of file".
    NoNewline,
}

/// One row of a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    /// Its index: a stable key while the diff is shown.
    pub index: u32,
    pub kind: DiffRowKind,
    pub file: u32,
    /// The hunk it belongs to (`None` on a file's heading).
    pub hunk: Option<u32>,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    /// The line's text, a hunk's `@@` line, or a file's path.
    pub text: String,
}

/// A review comment on a range of a diff's lines (or a whole file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewComment {
    pub path: String,
    /// The line it starts on, in the new file (or the old one for removed
    /// lines, then `before` is true).
    pub line: Option<u32>,
    pub before: bool,
    /// The diff lines it is about, as they read in the patch.
    pub excerpt: String,
    pub text: String,
}

/// Where each row is: file, hunk (`u32::MAX` for the file's heading) and
/// line (`u32::MAX` for the hunk's heading).
#[derive(Debug, Clone, Copy)]
struct RowAt {
    file: u32,
    hunk: u32,
    line: u32,
}

const HEADING: u32 = u32::MAX;

/// A parsed diff, read by window.
pub(crate) struct LoadedDiff {
    scope: ReviewScope,
    files: Vec<FileDiff>,
    rows: Vec<RowAt>,
    truncated: bool,
}

/// Every loaded diff, by thread.
#[derive(Default)]
pub(crate) struct Diffs(HashMap<ThreadId, LoadedDiff>);

fn kind_label(kind: FileDiffKind) -> &'static str {
    match kind {
        FileDiffKind::Added => "Added",
        FileDiffKind::Deleted => "Deleted",
        FileDiffKind::Modified => "Modified",
        FileDiffKind::Renamed => "Renamed",
        FileDiffKind::Copied => "Copied",
    }
}

impl LoadedDiff {
    fn new(scope: ReviewScope, files: Vec<FileDiff>, truncated: bool) -> Self {
        let lines: usize = files.iter().map(|f| 1 + f.hunks.iter().map(|h| 1 + h.lines.len()).sum::<usize>()).sum();
        let mut rows = Vec::with_capacity(lines);
        for (f, file) in files.iter().enumerate() {
            rows.push(RowAt { file: f as u32, hunk: HEADING, line: HEADING });
            for (h, hunk) in file.hunks.iter().enumerate() {
                rows.push(RowAt { file: f as u32, hunk: h as u32, line: HEADING });
                rows.extend((0..hunk.lines.len()).map(|l| RowAt { file: f as u32, hunk: h as u32, line: l as u32 }));
            }
        }
        LoadedDiff { scope, files, rows, truncated }
    }

    fn summary(&self, thread: u64) -> DiffSummary {
        let mut first_row = 0u32;
        let mut files = Vec::with_capacity(self.files.len());
        for (index, file) in self.files.iter().enumerate() {
            files.push(DiffFileRow {
                index: index as u32,
                path: file.path().to_owned(),
                old_path: (file.kind == FileDiffKind::Renamed).then(|| file.old_path.clone()).flatten(),
                kind: kind_label(file.kind).to_owned(),
                additions: file.additions,
                deletions: file.deletions,
                binary: file.binary,
                hunks: file.hunks.len() as u32,
                first_row,
            });
            first_row += 1 + file.hunks.iter().map(|h| 1 + h.lines.len() as u32).sum::<u32>();
        }
        DiffSummary {
            thread,
            scope: self.scope.clone(),
            additions: self.files.iter().map(|f| f.additions).sum(),
            deletions: self.files.iter().map(|f| f.deletions).sum(),
            files,
            rows: self.rows.len() as u32,
            truncated: self.truncated,
        }
    }

    fn row(&self, index: usize) -> Option<DiffRow> {
        let at = *self.rows.get(index)?;
        let file = &self.files[at.file as usize];
        let base = DiffRow { index: index as u32, kind: DiffRowKind::File, file: at.file, hunk: None, old_no: None, new_no: None, text: String::new() };
        if at.hunk == HEADING {
            let text = match (&file.old_path, &file.new_path) {
                (Some(old), Some(new)) if old != new => format!("{old} → {new}"),
                _ => file.path().to_owned(),
            };
            return Some(DiffRow { text, ..base });
        }
        let hunk = &file.hunks[at.hunk as usize];
        if at.line == HEADING {
            let header = file.text(hunk.header).trim();
            let mut text = format!("@@ -{},{} +{},{} @@", hunk.old_start, hunk.old_len, hunk.new_start, hunk.new_len);
            if !header.is_empty() {
                text.push(' ');
                text.push_str(header);
            }
            return Some(DiffRow { kind: DiffRowKind::Hunk, hunk: Some(at.hunk), text, ..base });
        }
        let line = &hunk.lines[at.line as usize];
        let kind = match line.kind {
            LineKind::Context => DiffRowKind::Context,
            LineKind::Added => DiffRowKind::Added,
            LineKind::Removed => DiffRowKind::Removed,
            LineKind::NoNewline => DiffRowKind::NoNewline,
        };
        let text = if kind == DiffRowKind::NoNewline { "No newline at end of file".to_owned() } else { file.line_text(line).to_owned() };
        Some(DiffRow { kind, hunk: Some(at.hunk), old_no: line.old_no, new_no: line.new_no, text, ..base })
    }

    /// The patch text of rows `from..=to` (one file), for a comment's quote:
    /// each run of lines of one hunk under its own `@@` header, so a range
    /// that spans hunks keeps its line numbers.
    fn excerpt(&self, from: usize, to: usize) -> String {
        let Some(file) = self.rows.get(from).map(|at| at.file) else { return String::new() };
        let picked: Vec<(usize, usize)> = self
            .rows
            .get(from..=to.min(self.rows.len().saturating_sub(1)))
            .unwrap_or_default()
            .iter()
            .filter(|at| at.file == file && at.hunk != HEADING && at.line != HEADING)
            .filter(|at| self.files[file as usize].hunks[at.hunk as usize].lines[at.line as usize].kind != LineKind::NoNewline)
            .map(|at| (at.hunk as usize, at.line as usize))
            .collect();
        diff::excerpt_lines(&self.files[file as usize], &picked)
    }
}

/// The key a pull request's diff is kept under, in place of a thread's
/// id (thread ids never reach the top bit).
pub fn pr_diff_key(project: u64, number: u64) -> u64 {
    (1 << 63) | (project.wrapping_mul(1_000_003) ^ number) & !(1 << 63)
}

/// The follow-up message that hands review comments to the agent, each
/// with its file, line and the quoted diff it is about: the desktop
/// review's message.
pub fn comments_message(comments: &[ReviewComment]) -> String {
    let mut out = String::from(if comments.len() == 1 {
        "I reviewed your changes and left a comment. Please address it.\n"
    } else {
        "I reviewed your changes and left some comments. Please address each of them.\n"
    });
    for (n, c) in comments.iter().enumerate() {
        out.push('\n');
        if comments.len() > 1 {
            out.push_str(&format!("{}. ", n + 1));
        }
        let location = match c.line {
            Some(line) => format!(":{line}` (line {line}{})", if c.before { " (before)" } else { "" }),
            None => "` (whole file)".to_owned(),
        };
        out.push_str(&format!("`{}{location}\n", c.path));
        if !c.excerpt.trim().is_empty() {
            let fence = if c.excerpt.contains("```") { "````" } else { "```" };
            out.push_str(fence);
            out.push_str("diff\n");
            out.push_str(&c.excerpt);
            if !c.excerpt.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(fence);
            out.push('\n');
        }
        out.push_str(c.text.trim());
        out.push('\n');
    }
    out
}

impl OrbitCore {
    /// Reads `thread`'s changes in `scope` from the host and keeps them for
    /// [`Self::diff_rows`]. Replaces the diff read before for that thread.
    pub async fn load_diff(&self, thread: u64, scope: ReviewScope) -> Result<DiffSummary, MobileError> {
        let request = orbit_proto::review::DiffRequest::new(ThreadId(thread), scope.wire());
        let command = Command::Review(Box::new(orbit_proto::review::ReviewCommand::Diff(request)));
        let (patch, truncated) = match self.inner.ask(command).await? {
            Reply::Review(reply) => match *reply {
                orbit_proto::review::ReviewReply::Diff(d) => (d.patch, d.truncated),
                _ => return Err(MobileError::host("The computer answered something else.")),
            },
            Reply::Diff(patch) => (patch, false),
            _ => return Err(MobileError::host("The computer answered something else.")),
        };
        let loaded = LoadedDiff::new(scope, diff::parse(&patch), truncated);
        let summary = loaded.summary(thread);
        self.inner.lock().view.code.diffs.0.insert(ThreadId(thread), loaded);
        Ok(summary)
    }

    /// Reads pull request `number`'s whole diff from `project`'s host,
    /// kept like a thread's under [`pr_diff_key`] for [`Self::diff_rows`].
    /// Read only: nothing of it reverts.
    pub async fn load_pr_diff(&self, project: u64, number: u64) -> Result<DiffSummary, MobileError> {
        let command = Command::Forge(orbit_proto::ForgeCommand::PullRequestDiff { project: orbit_proto::ProjectId(project), number });
        let patch = match self.inner.ask(command).await? {
            Reply::Diff(patch) => patch,
            _ => return Err(MobileError::host("The computer answered something else.")),
        };
        let key = pr_diff_key(project, number);
        let loaded = LoadedDiff::new(ReviewScope::Base(format!("#{number}")), diff::parse(&patch), false);
        let summary = loaded.summary(key);
        self.inner.lock().view.code.diffs.0.insert(ThreadId(key), loaded);
        Ok(summary)
    }

    /// The diff read last for `thread`, if any.
    pub fn diff_summary(&self, thread: u64) -> Option<DiffSummary> {
        self.inner.lock().view.code.diffs.0.get(&ThreadId(thread)).map(|d| d.summary(thread))
    }

    /// `count` rows of `thread`'s diff from `start` (the visible window).
    pub fn diff_rows(&self, thread: u64, start: u32, count: u32) -> Vec<DiffRow> {
        let shared = self.inner.lock();
        let Some(diff) = shared.view.code.diffs.0.get(&ThreadId(thread)) else { return Vec::new() };
        let end = (start as usize).saturating_add(count as usize).min(diff.rows.len());
        (start as usize..end).filter_map(|i| diff.row(i)).collect()
    }

    /// Forgets `thread`'s diff (its page closed).
    pub fn close_diff(&self, thread: u64) {
        self.inner.lock().view.code.diffs.0.remove(&ThreadId(thread));
    }

    /// A comment's quote and place for diff rows `from..=to` of `thread`.
    pub fn comment_at(&self, thread: u64, from: u32, to: u32, text: String) -> Option<ReviewComment> {
        let shared = self.inner.lock();
        let diff = shared.view.code.diffs.0.get(&ThreadId(thread))?;
        let first = diff.row(from as usize)?;
        let path = diff.files[first.file as usize].path().to_owned();
        if first.kind == DiffRowKind::File {
            return Some(ReviewComment { path, line: None, before: false, excerpt: String::new(), text });
        }
        let (line, before) = match (first.new_no, first.old_no) {
            (Some(new), _) => (Some(new), false),
            (None, Some(old)) => (Some(old), true),
            _ => (None, false),
        };
        Some(ReviewComment { path, line, before, excerpt: diff.excerpt(from as usize, to as usize), text })
    }

    /// Reverts one file of `thread`'s diff on the host, then reads the
    /// diff again.
    pub async fn revert_file(&self, thread: u64, file: u32) -> Result<DiffSummary, MobileError> {
        let (patch, scope) = {
            let shared = self.inner.lock();
            let diff = shared.view.code.diffs.0.get(&ThreadId(thread)).ok_or_else(|| MobileError::invalid("Read the changes first."))?;
            let file = diff.files.get(file as usize).ok_or_else(|| MobileError::invalid("That file isn’t in the changes any more."))?;
            (diff::file_patch(file), diff.scope.clone())
        };
        self.inner.ask(Command::RevertPatch { thread: ThreadId(thread), patch }).await?;
        self.load_diff(thread, scope).await
    }

    /// Reverts one hunk of a file of `thread`'s diff on the host, then
    /// reads the diff again.
    pub async fn revert_hunk(&self, thread: u64, file: u32, hunk: u32) -> Result<DiffSummary, MobileError> {
        let (patch, scope) = {
            let shared = self.inner.lock();
            let diff = shared.view.code.diffs.0.get(&ThreadId(thread)).ok_or_else(|| MobileError::invalid("Read the changes first."))?;
            let file = diff.files.get(file as usize).ok_or_else(|| MobileError::invalid("That file isn’t in the changes any more."))?;
            if hunk as usize >= file.hunks.len() {
                return Err(MobileError::invalid("That change isn’t in the file any more."));
            }
            (diff::hunk_patch(file, hunk as usize), diff.scope.clone())
        };
        self.inner.ask(Command::RevertPatch { thread: ThreadId(thread), patch }).await?;
        self.load_diff(thread, scope).await
    }

    /// Sends review comments to the agent as one message (queued while a
    /// turn runs).
    pub fn send_comments(&self, thread: u64, comments: &[ReviewComment]) {
        if comments.is_empty() {
            return;
        }
        self.send(thread, comments_message(comments), Vec::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,3 @@ fn main
 one
-two
+TWO
 three
diff --git a/b.txt b/b.txt
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/b.txt
@@ -0,0 +1 @@
+hello
\\ No newline at end of file
";

    #[test]
    fn a_diff_reads_as_flat_rows_by_window() {
        let diff = LoadedDiff::new(ReviewScope::Thread, diff::parse(PATCH), false);
        let summary = diff.summary(1);
        assert_eq!(summary.files.iter().map(|f| (f.path.as_str(), f.kind.as_str(), f.first_row)).collect::<Vec<_>>(), vec![
            ("src/a.rs", "Modified", 0),
            ("b.txt", "Added", 6)
        ]);
        assert_eq!((summary.additions, summary.deletions, summary.rows), (2, 1, 10));
        let rows: Vec<(DiffRowKind, String)> = (0..10).filter_map(|i| diff.row(i)).map(|r| (r.kind, r.text)).collect();
        assert_eq!(rows[0], (DiffRowKind::File, "src/a.rs".into()));
        assert_eq!(rows[1], (DiffRowKind::Hunk, "@@ -1,3 +1,3 @@ fn main".into()));
        assert_eq!(rows[3], (DiffRowKind::Removed, "two".into()));
        assert_eq!(rows[4], (DiffRowKind::Added, "TWO".into()));
        assert_eq!(rows[9].0, DiffRowKind::NoNewline);
        assert_eq!(diff.excerpt(2, 4), "@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n");
        assert!(diff.row(10).is_none());
    }

    #[test]
    fn comments_become_one_message_for_the_agent() {
        let one = ReviewComment { path: "src/a.rs".into(), line: Some(2), before: false, excerpt: "+TWO\n".into(), text: "Lowercase, please.".into() };
        let message = comments_message(std::slice::from_ref(&one));
        assert!(message.starts_with("I reviewed your changes and left a comment."));
        assert!(message.contains("`src/a.rs:2` (line 2)\n```diff\n+TWO\n```\nLowercase, please."), "{message}");
        let file = ReviewComment { path: "b.txt".into(), line: None, before: false, excerpt: String::new(), text: "Drop it.".into() };
        let message = comments_message(&[one, file]);
        assert!(message.contains("2. `b.txt` (whole file)\nDrop it."), "{message}");
    }

    #[test]
    fn a_large_diff_keeps_one_small_index_entry_per_row() {
        let mut patch = String::from("diff --git a/big b/big\n--- a/big\n+++ b/big\n@@ -0,0 +1,200000 @@\n");
        for n in 0..200_000 {
            patch.push_str(&format!("+line {n}\n"));
        }
        let diff = LoadedDiff::new(ReviewScope::Thread, diff::parse(&patch), false);
        assert_eq!(diff.rows.len(), 200_002);
        assert_eq!(std::mem::size_of::<RowAt>(), 12);
        assert_eq!(diff.row(150_002).unwrap().text, "line 150000");
    }
}
