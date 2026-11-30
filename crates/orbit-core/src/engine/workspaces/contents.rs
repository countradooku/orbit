//! Searching the text of a workspace's files (the palette's `%` mode and
//! `mod-shift-f`).
//!
//! A plain walk, gitignore-aware like the file index, reading each text file
//! once and matching the query literally: case-insensitive unless it has a
//! capital letter ("smart case"). Binary files (a NUL byte near the start)
//! and files over [`MAX_FILE_BYTES`] are skipped, and the walk stops after
//! [`MAX_FILES`] files or once `limit` lines matched, so a huge checkout
//! answers in bounded time.
//!
//! Everything here blocks; the engine runs it on the blocking pool.

use std::ops::Range;
use std::path::Path;

use orbit_proto::{ContentMatch, ContentResults};

/// Files larger than this are not read.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Files read at most per search.
const MAX_FILES: u32 = 20_000;
/// Matching lines kept per file, so one generated file cannot fill the list.
const PER_FILE: usize = 20;
/// Lines longer than this (in chars) are cut around their first match.
const LINE_CHARS: usize = 200;
/// Chars kept before the first match of a cut line.
const LEAD_CHARS: usize = 60;
/// Most lines a search returns, whatever the caller asks.
const MAX_LIMIT: u32 = 500;

/// Searches the files under `root` for `query`.
pub(crate) fn search(root: &Path, query: &str, limit: u32) -> Result<ContentResults, String> {
    if !root.is_dir() {
        return Err(format!("“{}” is not a folder Orbit can read.", root.display()));
    }
    let query = query.trim();
    let mut results = ContentResults::default();
    if query.is_empty() {
        return Ok(results);
    }
    let needle = Needle::new(query);
    let limit = limit.clamp(1, MAX_LIMIT) as usize;
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|e| e.file_name() != ".git")
        .sort_by_file_path(|a, b| a.cmp(b))
        .build();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        if results.files >= MAX_FILES {
            results.truncated = true;
            break;
        }
        if entry.metadata().map_or(true, |m| m.len() > MAX_FILE_BYTES) {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else { continue };
        results.files += 1;
        if memchr::memchr(0, &bytes[..bytes.len().min(8 * 1024)]).is_some() {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let Ok(relative) = entry.path().strip_prefix(root) else { continue };
        let path = relative.to_string_lossy().replace('\\', "/");
        let mut in_file = 0;
        for (ix, line) in text.lines().enumerate() {
            let ranges = needle.find(line);
            if ranges.is_empty() {
                continue;
            }
            if results.matches.len() >= limit {
                results.truncated = true;
                return Ok(results);
            }
            let (text, ranges) = clip(line, ranges);
            results.matches.push(ContentMatch {
                path: path.clone(),
                line: u32::try_from(ix + 1).unwrap_or(u32::MAX),
                text,
                ranges: ranges.into_iter().map(|r| (r.start as u32, r.end as u32)).collect(),
            });
            in_file += 1;
            if in_file >= PER_FILE {
                break;
            }
        }
    }
    Ok(results)
}

/// The query, ready to match lines.
pub(crate) struct Needle {
    /// Lowercased unless the query has a capital letter.
    text: String,
    case_sensitive: bool,
}

impl Needle {
    pub(crate) fn new(query: &str) -> Self {
        let case_sensitive = query.chars().any(char::is_uppercase);
        let text = if case_sensitive { query.to_owned() } else { lower(query).0 };
        Self { text, case_sensitive }
    }

    /// Byte ranges of `line` the query matches, without overlaps.
    pub(crate) fn find(&self, line: &str) -> Vec<Range<usize>> {
        if self.text.is_empty() {
            return Vec::new();
        }
        if self.case_sensitive {
            return line.match_indices(&self.text).map(|(at, m)| at..at + m.len()).collect();
        }
        // Match in a lowercased copy and map the ranges back: lowercasing
        // can change a char's length in bytes.
        let (lowered, origin) = lower(line);
        lowered
            .match_indices(&self.text)
            .filter_map(|(at, m)| {
                let start = *origin.get(at)?;
                let last = *origin.get(at + m.len() - 1)?;
                let end = last + line[last..].chars().next().map_or(1, char::len_utf8);
                Some(start..end)
            })
            .collect()
    }
}

/// `text` lowercased, and for each byte of the result the byte of `text`
/// whose char produced it.
fn lower(text: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut origin = Vec::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        for l in c.to_lowercase() {
            out.push(l);
            origin.extend(std::iter::repeat_n(at, l.len_utf8()));
        }
    }
    (out, origin)
}

/// Cuts a long line around its first match; the ranges follow the cut and
/// those past it are dropped.
fn clip(line: &str, ranges: Vec<Range<usize>>) -> (String, Vec<Range<usize>>) {
    let line = line.trim_end_matches('\r');
    if line.chars().count() <= LINE_CHARS {
        let ranges = ranges.into_iter().filter(|r| r.end <= line.len()).collect();
        return (line.to_owned(), ranges);
    }
    let first = ranges.first().map_or(0, |r| r.start);
    let lead = line[..first].chars().count().saturating_sub(LEAD_CHARS);
    let start = line.char_indices().nth(lead).map_or(0, |(at, _)| at);
    let end = line[start..].char_indices().nth(LINE_CHARS).map_or(line.len(), |(at, _)| start + at);
    let prefix = if start > 0 { "…" } else { "" };
    let suffix = if end < line.len() { "…" } else { "" };
    let shift = prefix.len();
    let text = format!("{prefix}{}{suffix}", &line[start..end]);
    let ranges = ranges
        .into_iter()
        .filter(|r| r.start >= start && r.end <= end)
        .map(|r| r.start - start + shift..r.end - start + shift)
        .collect();
    (text, ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowercase_queries_ignore_case_and_capitals_do_not() {
        let any = Needle::new("token");
        assert_eq!(any.find("Token and TOKEN and token"), vec![0..5, 10..15, 20..25]);
        let exact = Needle::new("Token");
        assert_eq!(exact.find("Token and TOKEN and token"), vec![0..5]);
    }

    #[test]
    fn ranges_stay_on_the_original_text_when_lowercasing_changes_lengths() {
        // `İ` lowercases to two chars (three bytes), one more than it has.
        let needle = Needle::new("straße");
        let line = "İ STRASSE Straße";
        let ranges = needle.find(line);
        assert_eq!(ranges.len(), 1);
        assert_eq!(&line[ranges[0].clone()], "Straße");
    }

    #[test]
    fn long_lines_are_cut_around_the_first_match() {
        let line = format!("{}needle{}", "a".repeat(500), "b".repeat(500));
        let (text, ranges) = clip(&line, Needle::new("needle").find(&line));
        assert!(text.starts_with('…') && text.ends_with('…'), "{text}");
        assert_eq!(&text[ranges[0].clone()], "needle");
        assert!(text.chars().count() <= LINE_CHARS + 2);
    }
}
