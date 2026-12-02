//! Issue and pull request addresses in a thread's first message, read from
//! the host before its title is written: "fix https://github.com/o/r/issues/12"
//! is titled after what issue 12 says, not after its number. At most two
//! addresses are read, each for at most three seconds; one that can't be
//! read is named as unavailable and the title is written anyway.

use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_proto::*;

use crate::forge::links::parse_pr_url;
use crate::forge::{Forge, ForgeConfig};
use crate::git::Git;

/// Addresses read per title.
const MAX_LINKS: usize = 2;
/// How long one read may take.
const READ_TIMEOUT: Duration = Duration::from_secs(3);
/// How much of each subject the prompt carries.
const TITLE_CHARS: usize = 300;
const BODY_CHARS: usize = 1_200;

/// An issue or pull request named by its address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleLink {
    pub url: String,
    pub number: u64,
    pub kind: LinkKind,
    pub tracker: TrackerKind,
}

/// The issue and pull request addresses in `message`, first two, without
/// query or fragment, each once.
pub fn title_links(message: &str) -> Vec<TitleLink> {
    let mut out: Vec<TitleLink> = Vec::new();
    for word in message.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '(' | ')' | '[' | ']' | '`')) {
        let Some(start) = word.find("https://") else { continue };
        let candidate = word[start..].trim_end_matches(['.', ',', ':', ';', '!', '?', '*']);
        let Some(link) = parse_link(candidate) else { continue };
        if !out.iter().any(|l| l.url == link.url) {
            out.push(link);
        }
        if out.len() == MAX_LINKS {
            break;
        }
    }
    out
}

fn parse_link(url: &str) -> Option<TitleLink> {
    if let Some(pr) = parse_pr_url(url) {
        let tracker = if pr.kind == ForgeKind::GitLab { TrackerKind::GitLab } else { TrackerKind::GitHub };
        return Some(TitleLink { url: pr.url, number: pr.number, kind: LinkKind::PullRequest, tracker });
    }
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    let segments: Vec<&str> = path.split(['?', '#']).next()?.split('/').filter(|s| !s.is_empty()).collect();
    // GitLab: <group…>/<name>/-/issues/<n>
    if let Some(at) = segments.windows(2).position(|w| w == ["-", "issues"])
        && at >= 2
    {
        let number = segments.get(at + 2)?.parse().ok()?;
        let url = format!("https://{host}/{}/-/issues/{number}", segments[..at].join("/"));
        return Some(TitleLink { url, number, kind: LinkKind::Issue, tracker: TrackerKind::GitLab });
    }
    // GitHub: <owner>/<name>/issues/<n>
    if segments.len() >= 4 && segments[2] == "issues" {
        let number = segments[3].parse().ok()?;
        let url = format!("https://{host}/{}/{}/issues/{number}", segments[0], segments[1]);
        return Some(TitleLink { url, number, kind: LinkKind::Issue, tracker: TrackerKind::GitHub });
    }
    None
}

/// What a title prompt adds for the subjects read: each address with its
/// title and the start of its description.
pub fn linked_context(subjects: &[(String, Option<(String, String)>)]) -> String {
    let parts: Vec<String> = subjects
        .iter()
        .map(|(url, subject)| match subject {
            Some((title, body)) => {
                let title: String = title.chars().take(TITLE_CHARS).collect();
                let body: String = body.chars().take(BODY_CHARS).collect();
                if body.trim().is_empty() { format!("{url}\nTitle: {title}") } else { format!("{url}\nTitle: {title}\n{}", body.trim()) }
            }
            None => format!("{url}: unavailable"),
        })
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    format!(
        "\n\nThe first message links to these; name the task after what they are about, not after their numbers:\n<linked>\n{}\n</linked>",
        parts.join("\n\n")
    )
}

/// Reads each link's title and description from the project's host.
pub(crate) async fn read_subjects(
    service: &Forge,
    config: &ForgeConfig,
    git: &Git,
    repo: Option<PathBuf>,
    links: Vec<TitleLink>,
) -> Vec<(String, Option<(String, String)>)> {
    let mut out = Vec::new();
    for link in links {
        let read = read_one(service, config, git, repo.as_deref(), &link);
        let subject = tokio::time::timeout(READ_TIMEOUT, read).await.ok().flatten();
        out.push((link.url, subject));
    }
    out
}

async fn read_one(service: &Forge, config: &ForgeConfig, git: &Git, repo: Option<&Path>, link: &TitleLink) -> Option<(String, String)> {
    match link.kind {
        LinkKind::PullRequest => {
            let repo = repo?;
            let detail = service.pull_request(config, git, repo, link.number, false).await.ok()?.value;
            // Another repository's pull request with the same number.
            (detail.pr.url == link.url || detail.pr.url.is_empty()).then_some((detail.pr.title, detail.body))
        }
        LinkKind::Issue => {
            // Only the project's own host is asked (no repository, no read).
            let repo = Some(repo?);
            let detail = service.issue(config, git, repo, link.tracker, &link.number.to_string(), false).await.ok()?;
            (detail.issue.url.is_empty() || detail.issue.url == link.url).then_some((detail.issue.title, detail.body))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_and_pull_request_addresses_are_found_once_and_cleaned() {
        let message = "Fix https://github.com/acme/api/issues/12?x=1#c3, see (https://github.com/acme/api/pull/40/files) \
                       and https://github.com/acme/api/issues/12 again, plus https://gitlab.com/g/s/r/-/issues/7.";
        let links = title_links(message);
        assert_eq!(links.len(), 2, "at most two");
        assert_eq!(links[0].url, "https://github.com/acme/api/issues/12");
        assert_eq!((links[0].kind, links[0].number), (LinkKind::Issue, 12));
        assert_eq!(links[1].url, "https://github.com/acme/api/pull/40");
        assert_eq!(links[1].kind, LinkKind::PullRequest);
        let gitlab = title_links("see https://gitlab.com/g/s/r/-/issues/7.");
        assert_eq!(gitlab[0].url, "https://gitlab.com/g/s/r/-/issues/7");
        assert_eq!(gitlab[0].tracker, TrackerKind::GitLab);
        assert!(title_links("read https://example.com/docs and http://github.com/a/b/issues/1").is_empty());
    }

    #[test]
    fn the_prompt_names_what_was_read_and_what_was_not() {
        assert_eq!(linked_context(&[]), "");
        let text = linked_context(&[
            ("https://github.com/a/b/issues/1".into(), Some(("Login loops on Safari".into(), "Steps: …".into()))),
            ("https://github.com/a/b/pull/2".into(), None),
        ]);
        assert!(text.contains("https://github.com/a/b/issues/1\nTitle: Login loops on Safari\nSteps: …"));
        assert!(text.contains("https://github.com/a/b/pull/2: unavailable"));
        let long = linked_context(&[("u".into(), Some(("t".repeat(500), "b".repeat(5_000))))]);
        assert!(long.len() < 2_000, "subjects are bounded");
    }
}
