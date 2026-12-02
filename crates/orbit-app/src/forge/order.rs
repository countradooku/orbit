//! How the pull request list is searched, sorted and grouped. Pure, so the
//! rules are tested without a window.

use orbit_proto::*;

/// A section of a grouped list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    ReviewRequested,
    Authored,
    Others,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::ReviewRequested => "Review requested",
            Group::Authored => "Created by you",
            Group::Others => "Others",
        }
    }
}

/// Which section `pr` belongs in for the signed-in `me`.
pub fn group_of(pr: &PullRequest, me: &str) -> Group {
    if !me.is_empty() && pr.requested.iter().any(|r| r.eq_ignore_ascii_case(me)) {
        Group::ReviewRequested
    } else if !me.is_empty() && pr.author.eq_ignore_ascii_case(me) {
        Group::Authored
    } else {
        Group::Others
    }
}

/// Every word of `query` appears in the number, title, author, branches or
/// labels (case ignored).
pub fn matches(pr: &PullRequest, query: &str) -> bool {
    let haystack = format!(
        "#{} {} {} {} {} {}",
        pr.number,
        pr.title,
        pr.author,
        pr.head,
        pr.base,
        pr.labels.join(" ")
    )
    .to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| haystack.contains(word.trim_start_matches('!')))
}

/// Lower is closer to merging.
fn readiness(pr: &PullRequest) -> u8 {
    if pr.state == PrState::Draft {
        return 6;
    }
    let checks = pr.checks.overall();
    match (pr.mergeable, checks, pr.review) {
        (Mergeability::Conflicting, ..) => 5,
        (_, Some(CheckState::Failed), _) | (_, _, ReviewDecision::ChangesRequested) => 4,
        (Mergeability::Clean, Some(CheckState::Passed) | None, ReviewDecision::Approved | ReviewDecision::None) => 0,
        (_, Some(CheckState::Running | CheckState::Queued), _) => 2,
        (_, _, ReviewDecision::ReviewRequired) => 3,
        _ => 1,
    }
}

/// Lower waits on `me` more: a review asked of them, then their own pull
/// requests with changes requested or failing checks.
fn blocked_on(pr: &PullRequest, me: &str) -> u8 {
    let mine = !me.is_empty() && pr.author.eq_ignore_ascii_case(me);
    if group_of(pr, me) == Group::ReviewRequested {
        0
    } else if mine && (pr.review == ReviewDecision::ChangesRequested || pr.checks.failed > 0 || pr.mergeable == Mergeability::Conflicting) {
        1
    } else if mine {
        2
    } else {
        3
    }
}

/// Sorts in place; ties go to the most recently updated.
pub fn sort(prs: &mut [&PullRequest], sort: PrSort, me: &str) {
    prs.sort_by(|a, b| {
        let primary = match sort {
            PrSort::Updated => std::cmp::Ordering::Equal,
            PrSort::Newest => b.created_ms.cmp(&a.created_ms),
            PrSort::Oldest => a.created_ms.cmp(&b.created_ms),
            PrSort::Readiness => readiness(a).cmp(&readiness(b)),
            PrSort::BlockedOnMe => blocked_on(a, me).cmp(&blocked_on(b, me)),
            PrSort::Size => (a.additions + a.deletions).cmp(&(b.additions + b.deletions)),
        };
        primary.then(b.updated_ms.cmp(&a.updated_ms))
    });
}

/// The rows a grouped list shows: a header before each non-empty section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Header(Group, usize),
    Pr(usize),
}

/// `prs` (already sorted) in sections, keeping order within each.
pub fn grouped(prs: &[&PullRequest], me: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    for group in [Group::ReviewRequested, Group::Authored, Group::Others] {
        let members: Vec<usize> = prs.iter().enumerate().filter(|(_, p)| group_of(p, me) == group).map(|(i, _)| i).collect();
        if !members.is_empty() {
            rows.push(Row::Header(group, members.len()));
            rows.extend(members.into_iter().map(Row::Pr));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(number: u64, author: &str, requested: &[&str]) -> PullRequest {
        PullRequest {
            number,
            title: format!("Change {number}"),
            author: author.into(),
            requested: requested.iter().map(|r| r.to_string()).collect(),
            updated_ms: number,
            created_ms: 100 - number,
            ..Default::default()
        }
    }

    #[test]
    fn search_matches_every_word_anywhere() {
        let mut p = pr(12, "alice", &[]);
        p.labels = vec!["perf".into()];
        p.head = "fast-search".into();
        assert!(matches(&p, "#12"));
        assert!(matches(&p, "alice perf"));
        assert!(matches(&p, "FAST"));
        assert!(!matches(&p, "alice bob"));
    }

    #[test]
    fn lists_sort_and_group_around_the_user() {
        let a = pr(1, "me", &[]);
        let b = pr(2, "bob", &["me"]);
        let mut c = pr(3, "carol", &[]);
        c.mergeable = Mergeability::Clean;
        c.review = ReviewDecision::Approved;
        let mut list = vec![&a, &b, &c];
        sort(&mut list, PrSort::Updated, "me");
        assert_eq!(list.iter().map(|p| p.number).collect::<Vec<_>>(), [3, 2, 1]);
        sort(&mut list, PrSort::BlockedOnMe, "me");
        assert_eq!(list[0].number, 2, "a review asked of me first");
        sort(&mut list, PrSort::Readiness, "me");
        assert_eq!(list[0].number, 3, "approved and clean first");
        sort(&mut list, PrSort::Oldest, "me");
        assert_eq!(list[0].number, 3);
        let rows = grouped(&list, "me");
        assert_eq!(rows[0], Row::Header(Group::ReviewRequested, 1));
        assert!(rows.contains(&Row::Header(Group::Authored, 1)) && rows.contains(&Row::Header(Group::Others, 1)));
        assert_eq!(rows.len(), 6);
    }
}
