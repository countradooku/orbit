//! Pull request links: the addresses an agent's commands print when they
//! open a pull request, and what a user types to link one by hand.

use orbit_proto::{ForgeKind, ForgeRepo, ThreadLink};

/// A pull (or merge) request named by its web address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrUrl {
    pub url: String,
    pub host: String,
    /// `owner/name`, or `group/sub/name` on GitLab.
    pub path: String,
    pub number: u64,
    pub kind: ForgeKind,
}

impl PrUrl {
    /// The link a thread keeps for it, titled once the host is asked.
    pub fn link(&self, title: String, manual: bool) -> ThreadLink {
        ThreadLink {
            kind: orbit_proto::LinkKind::PullRequest,
            url: self.url.clone(),
            key: format!("{}{}", self.kind.review_sigil(), self.number),
            title,
            manual,
        }
    }

    /// It belongs to `repo`.
    pub fn is_in(&self, repo: &ForgeRepo) -> bool {
        self.host.eq_ignore_ascii_case(&repo.host) && self.path.eq_ignore_ascii_case(&repo.path)
    }
}

/// Reads a pull request address: `https://github.com/o/r/pull/12` or
/// `https://gitlab.com/g/s/r/-/merge_requests/12`, with anything after the
/// number (`/files`, `#discussion`) ignored.
pub fn parse_pr_url(text: &str) -> Option<PrUrl> {
    let text = text.trim().trim_end_matches(['.', ',', ')', '>', '"', '\'']);
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    let segments: Vec<&str> = path.split(['/', '?', '#']).collect();
    // GitLab: <group…>/<name>/-/merge_requests/<n>
    if let Some(at) = segments.windows(2).position(|w| w == ["-", "merge_requests"]) {
        let number = segments.get(at + 2)?.parse().ok()?;
        if at < 2 {
            return None;
        }
        let repo = segments[..at].join("/");
        let url = format!("https://{host}/{repo}/-/merge_requests/{number}");
        return Some(PrUrl { url, host: host.to_ascii_lowercase(), path: repo, number, kind: ForgeKind::GitLab });
    }
    // GitHub: <owner>/<name>/pull/<n>
    if segments.len() >= 4 && segments[2] == "pull" {
        let number = segments[3].parse().ok()?;
        let repo = format!("{}/{}", segments[0], segments[1]);
        let url = format!("https://{host}/{repo}/pull/{number}");
        return Some(PrUrl { url, host: host.to_ascii_lowercase(), path: repo, number, kind: ForgeKind::GitHub });
    }
    None
}

/// Which part of a pull request an address points at, from its path tab
/// (`/files`, `/diffs`, `/commits`) and its `#fragment`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrAnchor {
    /// The description, or a heading in it (`#summary`, `#how-to-test`).
    Summary(String),
    /// A comment, review or event in the conversation (`#issuecomment-1`,
    /// `#pullrequestreview-2`, GitLab's `#note_3`). Lower-case.
    Timeline(String),
    /// The changes, or a file or line in them (`/files#diff-…`,
    /// `#discussion_r4`, GitLab's `/diffs`).
    Changes(String),
    /// The commit list.
    Commits,
}

/// The `#fragment` of an address, lower-case: how a comment's own address
/// names it (`…/pull/3#issuecomment-12` → `issuecomment-12`); empty
/// without one.
pub fn fragment(url: &str) -> String {
    url.trim().split_once('#').map(|(_, f)| f.trim().to_ascii_lowercase()).unwrap_or_default()
}

/// Where in a pull request `url` points. A GitHub description heading may
/// be called `note_1` too: only on a GitLab merge request is `#note_<n>` a
/// comment (T3 Code sent such headings to the timeline).
pub fn pr_anchor(url: &str) -> Option<PrAnchor> {
    let pr = parse_pr_url(url)?;
    let text = url.trim();
    let fragment = text.split_once('#').map(|(_, f)| f).unwrap_or("");
    let path = text.split(['#', '?']).next().unwrap_or("");
    // The segment after the number: `files`, `changes`, `diffs`, `commits`.
    let after = path.trim_end_matches('/').rsplit('/').next().filter(|seg| seg.parse::<u64>().is_err()).unwrap_or("");
    let tab = after.to_ascii_lowercase();
    let anchor = fragment.to_ascii_lowercase();
    let numbered = |prefix: &str| anchor.strip_prefix(prefix).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let gitlab = pr.kind == ForgeKind::GitLab;
    let review_comment = numbered("discussion_r") || numbered("r") || anchor.starts_with("discussion-diff-");
    if review_comment || anchor.starts_with("diff-") || matches!(tab.as_str(), "files" | "changes" | "diffs") {
        // A GitLab note on the changes tab is still a comment.
        if gitlab && numbered("note_") {
            return Some(PrAnchor::Timeline(anchor));
        }
        return Some(PrAnchor::Changes(anchor));
    }
    if ["issuecomment-", "pullrequestreview-", "commitcomment-", "event-", "comment-"].iter().any(|p| numbered(p)) || (gitlab && numbered("note_")) {
        return Some(PrAnchor::Timeline(anchor));
    }
    if tab == "commits" {
        return Some(PrAnchor::Commits);
    }
    Some(PrAnchor::Summary(fragment.to_owned()))
}

/// The pull requests a finished command opened, from its command line and
/// output: `gh pr create` and `glab mr create` print the new address last.
/// Other commands (a `gh pr view`, a `curl` of some page) link nothing.
pub fn created_pull_requests(command: &str, output: &str) -> Vec<PrUrl> {
    let normalized = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let creates = normalized.contains("gh pr create")
        || normalized.contains("glab mr create")
        || normalized.contains("gh pr new")
        || normalized.contains("glab mr new");
    if !creates {
        return Vec::new();
    }
    let mut found: Vec<PrUrl> = Vec::new();
    for word in output.split(|c: char| c.is_whitespace() || c == '(' || c == '<' || c == '[') {
        if let Some(pr) = parse_pr_url(word)
            && !found.iter().any(|f| f.url == pr.url)
        {
            found.push(pr);
        }
    }
    found
}

/// What a user typed to link a pull request: a number (`12`, `#12`, `!12`)
/// on the project's repository, or an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    Number(u64),
    Url(PrUrl),
}

pub fn parse_link_target(text: &str) -> Option<LinkTarget> {
    let text = text.trim();
    let number = text.trim_start_matches(['#', '!']);
    if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) {
        return number.parse().ok().filter(|n| *n > 0).map(LinkTarget::Number);
    }
    parse_pr_url(text).map(LinkTarget::Url)
}

/// The command line of a tool call, from its title or JSON input.
pub fn tool_command(title: &str, input: &str) -> String {
    // Claude's Bash tool: {"command": "..."}; Codex: {"command": ["bash", "-lc", "..."]}.
    if let Ok(v) = sonic_rs::from_str::<sonic_rs::Value>(input) {
        use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
        if let Some(cmd) = v.get("command") {
            if let Some(s) = cmd.as_str() {
                return s.to_owned();
            }
            if let Some(parts) = cmd.as_array() {
                return parts.iter().filter_map(|p| p.as_str()).collect::<Vec<_>>().join(" ");
            }
        }
        if let Some(s) = v.get("cmd").and_then(|c| c.as_str()) {
            return s.to_owned();
        }
    }
    title.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_of_both_hosts_parse() {
        let gh = parse_pr_url("https://github.com/acme/widgets/pull/42/files").unwrap();
        assert_eq!((gh.kind, gh.path.as_str(), gh.number), (ForgeKind::GitHub, "acme/widgets", 42));
        assert_eq!(gh.url, "https://github.com/acme/widgets/pull/42");
        let gl = parse_pr_url("https://gitlab.com/group/sub/app/-/merge_requests/7#note_1").unwrap();
        assert_eq!((gl.kind, gl.path.as_str(), gl.number), (ForgeKind::GitLab, "group/sub/app", 7));
        assert_eq!(gl.url, "https://gitlab.com/group/sub/app/-/merge_requests/7");
        assert_eq!(gl.link("Fix".into(), false).key, "!7");
        assert_eq!(parse_pr_url("https://github.com/acme/widgets/issues/3"), None);
        assert_eq!(parse_pr_url("not a url"), None);
    }

    #[test]
    fn an_address_says_which_part_of_the_pull_request_it_means() {
        let gh = "https://github.com/acme/widgets/pull/7";
        let gl = "https://gitlab.com/group/app/-/merge_requests/7";
        let at = |url: String| pr_anchor(&url).unwrap();
        assert_eq!(at(gh.into()), PrAnchor::Summary(String::new()));
        assert_eq!(at(format!("{gh}#how-to-test")), PrAnchor::Summary("how-to-test".into()));
        for anchor in ["issuecomment-12", "pullrequestreview-9", "commitcomment-3", "event-4", "comment-5"] {
            assert_eq!(at(format!("{gh}#{anchor}")), PrAnchor::Timeline(anchor.into()), "{anchor}");
        }
        assert_eq!(at(format!("{gh}#IssueComment-12")), PrAnchor::Timeline("issuecomment-12".into()));
        assert_eq!(at(format!("{gh}/files")), PrAnchor::Changes(String::new()));
        assert_eq!(at(format!("{gh}/files#diff-abc123R5")), PrAnchor::Changes("diff-abc123r5".into()));
        assert_eq!(at(format!("{gh}#discussion_r123")), PrAnchor::Changes("discussion_r123".into()));
        assert_eq!(at(format!("{gh}/commits")), PrAnchor::Commits);
        assert_eq!(at(format!("{gl}/diffs")), PrAnchor::Changes(String::new()));
        assert_eq!(pr_anchor("https://github.com/acme/widgets/issues/7"), None);
        assert_eq!(fragment(&format!("{gh}#IssueComment-12")), "issuecomment-12");
        assert_eq!(fragment(gh), "");
    }

    #[test]
    fn a_note_anchor_is_a_comment_only_on_gitlab() {
        let gh = "https://github.com/acme/widgets/pull/7";
        let gl = "https://gitlab.com/group/app/-/merge_requests/7";
        // A GitHub description heading named "Note 1" stays in the summary.
        assert_eq!(pr_anchor(&format!("{gh}#note_1")), Some(PrAnchor::Summary("note_1".into())));
        assert_eq!(pr_anchor(&format!("{gl}#note_1")), Some(PrAnchor::Timeline("note_1".into())));
        assert_eq!(pr_anchor(&format!("{gl}#NOTE_5")), Some(PrAnchor::Timeline("note_5".into())));
        assert_eq!(pr_anchor(&format!("{gl}/diffs#note_5")), Some(PrAnchor::Timeline("note_5".into())));
    }

    #[test]
    fn only_commands_that_open_a_pull_request_link_one() {
        let out = "Creating pull request for topic into main in acme/widgets\n\nhttps://github.com/acme/widgets/pull/12\n";
        let found = created_pull_requests("gh  pr create --fill", out);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].number, 12);
        assert!(created_pull_requests("gh pr view 12", out).is_empty());
        let glab = "Creating merge request for topic into main in g/app\n\n!8 Fix the parser (topic)\n https://gitlab.com/g/app/-/merge_requests/8\n";
        assert_eq!(created_pull_requests("glab mr create -f", glab)[0].number, 8);
    }

    #[test]
    fn recorded_create_outputs_link_their_pull_request() {
        let read = |name: &str| std::fs::read_to_string(format!("{}/tests/fixtures/forge/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let gh = created_pull_requests("gh pr create --title Fix --body-file -", &read("gh_pr_create.txt"));
        assert_eq!(gh.iter().map(|p| p.url.as_str()).collect::<Vec<_>>(), ["https://github.com/acme/widgets/pull/12"]);
        let glab = created_pull_requests("glab mr create --fill --yes", &read("glab_mr_create.txt"));
        assert_eq!(glab.iter().map(|p| (p.path.as_str(), p.number)).collect::<Vec<_>>(), [("group/app", 8)]);
    }

    #[test]
    fn link_targets_are_numbers_or_addresses() {
        assert_eq!(parse_link_target(" #12 "), Some(LinkTarget::Number(12)));
        assert_eq!(parse_link_target("!3"), Some(LinkTarget::Number(3)));
        assert_eq!(parse_link_target("0"), None);
        assert!(matches!(parse_link_target("https://github.com/a/b/pull/9"), Some(LinkTarget::Url(u)) if u.number == 9));
        assert_eq!(parse_link_target("fix the thing"), None);
    }

    #[test]
    fn command_lines_come_from_the_tool_input() {
        assert_eq!(tool_command("Bash", r#"{"command":"gh pr create --fill","description":"x"}"#), "gh pr create --fill");
        assert_eq!(tool_command("t", r#"{"command":["bash","-lc","glab mr create"]}"#), "bash -lc glab mr create");
        assert_eq!(tool_command("gh pr create", "not json"), "gh pr create");
    }
}
