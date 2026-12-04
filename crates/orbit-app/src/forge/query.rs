//! The pull request search: words, and qualifiers typed the way GitHub
//! takes them (`label:bug`, `-label:wip`, `author:@me`, `is:draft`,
//! `review:approved`, `checks:failing`). It narrows the fetched list on the
//! client, together with the Filters menu ([`Refine`]).

use orbit_proto::*;

use super::list::Refine;

/// A parsed search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrQuery {
    /// Lower-case words that must each appear in the title, number,
    /// branches, author or labels.
    pub words: Vec<String>,
    /// `label:a,b label:c`: every group must hold, a group by any of its
    /// labels. Lower-case.
    pub labels: Vec<Vec<String>>,
    /// `-label:wip`: none of these. Lower-case.
    pub excluded_labels: Vec<String>,
    /// `author:x` (`@me` is the signed-in account).
    pub author: Option<String>,
    /// `is:draft` / `-is:draft`.
    pub draft: Option<bool>,
    pub review: Option<ReviewDecision>,
    pub checks: Option<CheckState>,
}

impl PrQuery {
    /// Reads `raw`. `me` is the signed-in account, for `author:@me`.
    /// Unknown qualifiers are searched as words.
    pub fn parse(raw: &str, me: &str) -> PrQuery {
        let mut query = PrQuery::default();
        for token in tokens(raw) {
            let (negated, body) = match token.strip_prefix('-') {
                Some(rest) if rest.contains(':') => (true, rest),
                _ => (false, token.as_str()),
            };
            let Some((key, value)) = body.split_once(':').filter(|(_, v)| !v.is_empty()) else {
                query.words.push(token.to_lowercase());
                continue;
            };
            let value = value.replace('"', "");
            let value = value.as_str();
            let lower = value.to_lowercase();
            match (key.to_ascii_lowercase().as_str(), negated) {
                ("label", false) => {
                    let group: Vec<String> = lower.split(',').map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect();
                    if !group.is_empty() {
                        query.labels.push(group);
                    }
                }
                ("label", true) => query.excluded_labels.extend(lower.split(',').map(|l| l.trim().to_owned()).filter(|l| !l.is_empty())),
                ("author", false) => {
                    let who = value.trim_start_matches('@');
                    query.author = Some(if value.eq_ignore_ascii_case("@me") && !me.is_empty() { me.to_owned() } else { who.to_owned() });
                }
                ("is", negated) if lower == "draft" => query.draft = Some(!negated),
                ("review", false) => match review(&lower) {
                    Some(r) => query.review = Some(r),
                    None => query.words.push(token.to_lowercase()),
                },
                ("checks" | "status", false) => match checks(&lower) {
                    Some(c) => query.checks = Some(c),
                    None => query.words.push(token.to_lowercase()),
                },
                _ => query.words.push(token.to_lowercase()),
            }
        }
        query
    }

    pub fn is_empty(&self) -> bool {
        *self == PrQuery::default()
    }

    /// The search is only a number (`67611` or `#67611`): a pull request to
    /// open even when the fetched page doesn't hold it.
    pub fn number(&self) -> Option<u64> {
        let [word] = self.words.as_slice() else { return None };
        let rest = PrQuery { words: Vec::new(), ..self.clone() };
        if !rest.is_empty() {
            return None;
        }
        word.strip_prefix('#').unwrap_or(word).parse().ok().filter(|n| *n > 0)
    }

    /// The pull request passes the Filters menu and this search together.
    /// A typed qualifier outranks the menu's value for the same condition
    /// (draft, review, checks, author), but labels from both apply: a label
    /// picked in the menu and one typed must both hold.
    pub fn shows(&self, refine: &Refine, pr: &PullRequest) -> bool {
        let labels: Vec<String> = pr.labels.iter().map(|l| l.to_lowercase()).collect();
        let has = |name: &str| labels.iter().any(|l| l == name);
        let menu = Refine {
            drafts: self.draft.or(refine.drafts),
            review: self.review.or(refine.review),
            checks: self.checks.or(refine.checks),
            authors: if self.author.is_some() { Default::default() } else { refine.authors.clone() },
            labels: refine.labels.clone(),
        };
        menu.matches(pr)
            && self.author.as_ref().is_none_or(|a| a.eq_ignore_ascii_case(&pr.author))
            && self.labels.iter().all(|group| group.iter().any(|l| has(l)))
            && !self.excluded_labels.iter().any(|l| has(l))
            && self.words.iter().all(|w| words_match(w, pr))
    }
}

/// Splits on spaces, keeping `"quoted text"` (also after `label:`) whole.
fn tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in raw.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    // A lone quoted phrase is one word, without its quotes.
    out.into_iter().map(|t| if t.contains(':') { t } else { t.trim_matches('"').to_owned() }).filter(|t| !t.is_empty()).collect()
}

/// The word is the number, or appears in the number, title, author,
/// branches or labels ([`super::order::matches`]).
fn words_match(word: &str, pr: &PullRequest) -> bool {
    word.trim_start_matches(['#', '!']) == pr.number.to_string() || super::order::matches(pr, word)
}

fn review(value: &str) -> Option<ReviewDecision> {
    match value {
        "approved" => Some(ReviewDecision::Approved),
        "changes_requested" | "changes-requested" | "changes" => Some(ReviewDecision::ChangesRequested),
        "required" | "review_required" | "pending" => Some(ReviewDecision::ReviewRequired),
        _ => None,
    }
}

fn checks(value: &str) -> Option<CheckState> {
    match value {
        "failing" | "failure" | "failed" => Some(CheckState::Failed),
        "running" | "pending" => Some(CheckState::Running),
        "passing" | "success" | "passed" => Some(CheckState::Passed),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(number: u64, author: &str, labels: &[&str]) -> PullRequest {
        PullRequest {
            number,
            title: format!("Change {number}"),
            author: author.into(),
            head: format!("topic-{number}"),
            state: PrState::Open,
            labels: labels.iter().map(|l| l.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn qualifiers_and_words_are_read_apart() {
        let q = PrQuery::parse(r#"fast label:bug,"good first" -label:wip author:@me is:draft review:approved checks:failing"#, "octo");
        assert_eq!(q.words, ["fast"]);
        assert_eq!(q.labels, [vec!["bug".to_owned(), "good first".to_owned()]]);
        assert_eq!(q.excluded_labels, ["wip"]);
        assert_eq!(q.author.as_deref(), Some("octo"));
        assert_eq!((q.draft, q.review, q.checks), (Some(true), Some(ReviewDecision::Approved), Some(CheckState::Failed)));
        assert_eq!(PrQuery::parse("-is:draft", "").draft, Some(false));
        assert_eq!(PrQuery::parse("milestone:v2 review:soon", "").words, ["milestone:v2", "review:soon"]);
        assert_eq!(PrQuery::parse(r#"label:"needs review""#, "").labels, [vec!["needs review".to_owned()]]);
        assert!(PrQuery::parse("   ", "").is_empty());
    }

    #[test]
    fn a_label_picked_in_the_menu_applies_alongside_a_typed_one() {
        let both = pr(1, "dana", &["Docs", "bug"]);
        let docs_only = pr(2, "dana", &["docs"]);
        let bug_only = pr(3, "dana", &["bug"]);
        let mut refine = Refine::default();
        refine.labels.insert("Docs".into());
        let query = PrQuery::parse("label:bug", "");
        // T3 Code let the typed label replace the picked one.
        assert!(query.shows(&refine, &both));
        assert!(!query.shows(&refine, &docs_only), "the typed label still holds");
        assert!(!query.shows(&refine, &bug_only), "the picked label still holds");
        // Two typed groups both hold; a comma is either.
        let two = PrQuery::parse("label:bug label:docs", "");
        assert!(two.shows(&Refine::default(), &both) && !two.shows(&Refine::default(), &bug_only));
        let either = PrQuery::parse("label:bug,docs", "");
        assert!(either.shows(&Refine::default(), &docs_only) && either.shows(&Refine::default(), &bug_only));
        assert!(!PrQuery::parse("-label:bug", "").shows(&Refine::default(), &both));
    }

    #[test]
    fn a_typed_qualifier_outranks_the_menu_for_the_same_condition() {
        let mut refine = Refine::default();
        refine.authors.insert("bob".into());
        refine.drafts = Some(true);
        let alice = pr(4, "alice", &[]);
        assert!(!PrQuery::default().shows(&refine, &alice));
        assert!(PrQuery::parse("author:alice -is:draft", "").shows(&refine, &alice));
        assert!(PrQuery::parse("#4", "").shows(&Refine::default(), &alice));
        assert!(PrQuery::parse("TOPIC-4 change", "").shows(&Refine::default(), &alice));
        assert!(!PrQuery::parse("other", "").shows(&Refine::default(), &alice));
    }

    #[test]
    fn a_bare_number_names_a_pull_request_to_open() {
        assert_eq!(PrQuery::parse("67611", "").number(), Some(67611));
        assert_eq!(PrQuery::parse("#42", "").number(), Some(42));
        assert_eq!(PrQuery::parse("42 fix", "").number(), None);
        assert_eq!(PrQuery::parse("label:bug 42", "").number(), None);
        assert_eq!(PrQuery::parse("fix", "").number(), None);
        assert_eq!(PrQuery::parse("#0", "").number(), None);
    }
}
