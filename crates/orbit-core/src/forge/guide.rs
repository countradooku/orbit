//! Review guides: an agent reads a pull request in a temporary checkout
//! and writes the order to read it in, one stop per place, to a file the
//! Code tab shows.

use std::path::{Path, PathBuf};

use orbit_proto::*;
use sonic_rs::JsonValueTrait as _;

use super::json::{self, arr, s, u};

/// Where the agent writes the guide, inside its checkout.
pub const FILE: &str = ".orbit-review-guide.json";

/// The temporary checkout for `number` of the repository at `root`.
pub fn checkout_dir(data: &Path, project: ProjectId, number: u64) -> PathBuf {
    data.join("review-guides").join(format!("{project}-{number}"))
}

/// The guide written in `dir`, empty when there is none yet.
pub fn read(dir: &Path) -> Vec<GuideStop> {
    std::fs::read(dir.join(FILE)).map(|bytes| parse(&bytes)).unwrap_or_default()
}

/// `{"stops": [{"path", "line", "title", "note"}]}`, or the bare list.
pub fn parse(bytes: &[u8]) -> Vec<GuideStop> {
    let Ok(v) = json::parse(bytes, "review guide") else { return Vec::new() };
    let stops = if v.is_array() { json::items(&v) } else { arr(&v, "stops") };
    stops
        .iter()
        .map(|st| GuideStop { path: s(st, "path"), line: u(st, "line") as u32, title: s(st, "title"), note: s(st, "note") })
        .filter(|st| !st.path.is_empty() || !st.title.is_empty())
        .collect()
}

/// What the agent is asked to do.
pub fn prompt(pr: &PullRequestDetail, sigil: &str) -> String {
    format!(
        "Write a review guide for pull request {sigil}{} “{}” ({} → {}). This folder is a temporary checkout of its head commit; \
         read the change with `git diff {}...HEAD` (fetch the base first if needed).\n\n\
         Decide the order a reviewer should read the change in: the entry point and the core idea first, then what follows from \
         it, tests last. For each place write one stop: the file path (relative to this folder), the first line worth reading, \
         a short title, and a note in Markdown saying what to look for there and what could go wrong.\n\n\
         Write the guide to `{FILE}` in this folder as JSON: {{\"stops\": [{{\"path\": \"src/lib.rs\", \"line\": 42, \"title\": \"…\", \
         \"note\": \"…\"}}]}}. Keep it under 12 stops. Don't change any other file and don't push anything.\n\n\
         The description:\n\n{}",
        pr.pr.number,
        pr.pr.title,
        pr.pr.head,
        pr.pr.base,
        pr.pr.base,
        if pr.body.trim().is_empty() { "(none)" } else { pr.body.trim() }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guides_parse_from_either_shape() {
        let stops = parse(br#"{"stops":[{"path":"src/a.rs","line":3,"title":"Start","note":"The idea"},{"title":""}]}"#);
        assert_eq!(stops.len(), 1);
        assert_eq!((stops[0].path.as_str(), stops[0].line), ("src/a.rs", 3));
        assert_eq!(parse(br#"[{"path":"b.rs","title":"B"}]"#).len(), 1);
        assert!(parse(b"not json").is_empty());
    }
}
