//! What the copy keys put on the clipboard: the reference to share
//! (`mod+shift+c`) and a pull request's number (`mod+shift+k`).
//!
//! The pull request open on the Pull requests page comes first, then the
//! one the open thread is linked to; with neither, the reference is the
//! thread's own `orbit://thread/<id>` link and there is no number.

use orbit_proto::{LinkKind, PullRequest, Thread};

/// Text to copy and what the notice says once it is copied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    pub text: String,
    pub notice: &'static str,
}

/// The reference [`crate::actions::CopyReference`] copies.
pub fn reference(open_pr: Option<&PullRequest>, thread: Option<&Thread>) -> Option<Copied> {
    if let Some(pr) = open_pr {
        return Some(Copied { text: pr.url.clone(), notice: "Copied the pull request’s link." });
    }
    let thread = thread?;
    Some(match thread.links.iter().find(|l| l.kind == LinkKind::PullRequest) {
        Some(link) => Copied { text: link.url.clone(), notice: "Copied the pull request’s link." },
        None => Copied {
            text: format!("orbit://thread/{}", thread.id),
            notice: "Copied the thread’s link. Opening it shows this thread in Orbit.",
        },
    })
}

/// The number [`crate::actions::CopyPullRequestNumber`] copies, as the
/// host writes it (`#123`, `!45`).
pub fn pr_number(open_pr: Option<u64>, thread: Option<&Thread>) -> Option<Copied> {
    let text = match open_pr {
        Some(number) => format!("#{number}"),
        None => thread?.links.iter().find(|l| l.kind == LinkKind::PullRequest)?.key.clone(),
    };
    Some(Copied { text, notice: "Copied the pull request’s number." })
}

#[cfg(test)]
mod tests {
    use super::{pr_number, reference};
    use orbit_proto::{LinkKind, PullRequest, Thread, ThreadId, ThreadLink};

    fn thread(pr: bool) -> Thread {
        let mut thread = Thread { id: ThreadId(7), ..Default::default() };
        if pr {
            thread.links.push(ThreadLink {
                kind: LinkKind::PullRequest,
                url: "https://example.test/pr/12".into(),
                key: "#12".into(),
                title: "Fix".into(),
                manual: false,
            });
        }
        thread
    }

    #[test]
    fn the_open_pull_request_wins_then_the_threads_then_its_own_link() {
        let open = PullRequest { number: 40, url: "https://example.test/pr/40".into(), ..Default::default() };
        assert_eq!(reference(Some(&open), Some(&thread(true))).unwrap().text, "https://example.test/pr/40");
        assert_eq!(reference(None, Some(&thread(true))).unwrap().text, "https://example.test/pr/12");
        assert_eq!(reference(None, Some(&thread(false))).unwrap().text, format!("orbit://thread/{}", ThreadId(7)));
        assert_eq!(reference(None, None), None);
    }

    #[test]
    fn a_number_needs_a_pull_request() {
        assert_eq!(pr_number(Some(40), Some(&thread(true))).unwrap().text, "#40");
        assert_eq!(pr_number(None, Some(&thread(true))).unwrap().text, "#12");
        assert_eq!(pr_number(None, Some(&thread(false))), None);
    }
}
