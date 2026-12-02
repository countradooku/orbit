//! Bitbucket Cloud through its REST API (`api.bitbucket.org/2.0`): an
//! Atlassian API token with the account's email (Basic), or a repository,
//! project or workspace access token alone (Bearer).

use orbit_proto::*;
use sonic_rs::Value;

use super::json::{self, arr, b, quote, s, time, u};
use super::rest::{Rest, basic};
use super::{BoxFuture, ForgeError, ForgeHost, MergeRequest, OpenRequest, ReviewSubmission};

pub(crate) struct Bitbucket {
    pub repo: ForgeRepo,
    pub api: Rest,
}

impl Bitbucket {
    pub fn new(repo: ForgeRepo, token: String, email: String) -> Self {
        Self::with_base(repo, token, email, "https://api.bitbucket.org/2.0".into())
    }

    pub fn with_base(repo: ForgeRepo, token: String, email: String, base: String) -> Self {
        let auth = if email.is_empty() { format!("Bearer {token}") } else { basic(&email, &token) };
        let api = Rest { base, auth, host: repo.host.clone(), name: "Bitbucket" };
        Self { repo, api }
    }

    fn path(&self, rest: &str) -> String {
        format!("repositories/{}/{rest}", self.repo.path)
    }

    /// The signed-in account's uuid and name; access tokens have neither.
    async fn me(&self) -> Result<(String, String), ForgeError> {
        let v = self.api.get("user").await?;
        Ok((s(&v, "uuid"), s(&v, "display_name")))
    }

    async fn comment(&self, number: u64, body: &str, inline: Option<(&str, u32)>, parent: Option<&str>) -> Result<(), ForgeError> {
        let mut payload = format!(r#"{{"content":{{"raw":{}}}"#, quote(body));
        if let Some((path, line)) = inline {
            payload.push_str(&format!(r#","inline":{{"path":{},"to":{line}}}"#, quote(path)));
        }
        if let Some(parent) = parent {
            payload.push_str(&format!(r#","parent":{{"id":{parent}}}"#));
        }
        payload.push('}');
        self.api.json("POST", &self.path(&format!("pullrequests/{number}/comments")), Some(payload)).await.map(drop)
    }
}

impl ForgeHost for Bitbucket {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Bitbucket
    }

    fn auth(&self) -> BoxFuture<'_, ForgeAuth> {
        Box::pin(async move {
            match self.me().await {
                Ok((_, name)) => Ok(ForgeAuth::Ready { account: name }),
                // Access tokens can't read /user but can read their repository.
                Err(_) => self.api.get(&format!("repositories/{}", self.repo.path)).await.map(|_| ForgeAuth::Ready { account: String::new() }),
            }
        })
    }

    fn pull_requests(&self, filter: PrFilter, limit: u32) -> BoxFuture<'_, Vec<PullRequest>> {
        Box::pin(async move {
            let state = match filter {
                PrFilter::Merged => "MERGED",
                PrFilter::Closed => "DECLINED",
                _ => "OPEN",
            };
            let mut q = String::new();
            match filter {
                PrFilter::Authored | PrFilter::Assigned => q = format!("author.uuid=\"{}\"", self.me().await?.0),
                PrFilter::ReviewRequested => q = format!("reviewers.uuid=\"{}\"", self.me().await?.0),
                PrFilter::Mine => {
                    let me = self.me().await?.0;
                    q = format!("(author.uuid=\"{me}\" OR reviewers.uuid=\"{me}\")");
                }
                _ => {}
            }
            let mut url = self.path(&format!("pullrequests?state={state}&pagelen=50&sort=-updated_on"));
            if !q.is_empty() {
                url.push_str(&format!("&q={}", super::gitlab::encode(&q)));
            }
            let mut prs = Vec::new();
            loop {
                let v = self.api.get(&url).await?;
                prs.extend(arr(&v, "values").iter().map(parse_pr));
                match json::opt_s(&v, "next") {
                    Some(next) if (prs.len() as u32) < limit => url = next,
                    _ => break,
                }
            }
            prs.truncate(limit as usize);
            Ok(prs)
        })
    }

    fn pull_request_for_branch(&self, branch: &str) -> BoxFuture<'_, Option<PullRequest>> {
        let q = super::gitlab::encode(&format!("source.branch.name=\"{branch}\""));
        Box::pin(async move {
            let url = self.path(&format!("pullrequests?state=OPEN&state=MERGED&pagelen=5&sort=-updated_on&q={q}"));
            let v = self.api.get(&url).await?;
            let mut prs: Vec<PullRequest> = arr(&v, "values").iter().map(parse_pr).filter(|p| !p.cross_repo).collect();
            prs.sort_by_key(|p| (!p.state.is_open(), std::cmp::Reverse(p.updated_ms)));
            Ok(prs.into_iter().next())
        })
    }

    fn pull_request(&self, number: u64) -> BoxFuture<'_, PullRequestDetail> {
        Box::pin(async move {
            let pr = self.api.get(&self.path(&format!("pullrequests/{number}")));
            let comments = self.api.get(&self.path(&format!("pullrequests/{number}/comments?pagelen=100")));
            let statuses = self.api.get(&self.path(&format!("pullrequests/{number}/statuses?pagelen=50")));
            let commits = self.api.get(&self.path(&format!("pullrequests/{number}/commits?pagelen=100")));
            let (pr, comments, statuses, commits) = tokio::join!(pr, comments, statuses, commits);
            let v = pr?;
            let pr = parse_pr(&v);
            let mut detail = PullRequestDetail {
                body: s(&v, "description"),
                head_sha: s(&v, "source/commit/hash"),
                mergeable: pr.mergeable,
                merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase],
                reviews: arr(&v, "participants")
                    .iter()
                    .filter_map(|p| {
                        let state = match s(p, "state").as_str() {
                            "approved" => ReviewState::Approved,
                            "changes_requested" => ReviewState::ChangesRequested,
                            _ => return None,
                        };
                        Some(Review { author: s(p, "user/display_name"), state, body: String::new(), submitted_ms: time(p, "participated_on") })
                    })
                    .collect(),
                pr,
                ..Default::default()
            };
            if let Ok(comments) = comments {
                let all: Vec<&Value> = arr(&comments, "values").iter().filter(|c| !b(c, "deleted")).collect();
                let comment = |c: &Value| Comment {
                    author: s(c, "user/display_name"),
                    body: s(c, "content/raw"),
                    created_ms: time(c, "created_on"),
                    path: json::opt_s(c, "inline/path"),
                    line: json::at(c, "inline/to").map(|_| u(c, "inline/to") as u32),
                    id: u(c, "id").to_string(),
                    ..Default::default()
                };
                for root in all.iter().filter(|c| json::at(c, "parent").is_none()) {
                    let id = u(root, "id");
                    let mut replies: Vec<Comment> =
                        std::iter::once(comment(root)).chain(all.iter().filter(|c| u(c, "parent/id") == id).map(|c| comment(c))).collect();
                    replies.sort_by_key(|c| c.created_ms);
                    match json::opt_s(root, "inline/path") {
                        Some(path) => detail.threads.push(ReviewThread {
                            id: id.to_string(),
                            path,
                            line: u(root, "inline/to").max(u(root, "inline/from")) as u32,
                            old_side: json::at(root, "inline/to").is_none(),
                            resolved: json::at(root, "resolution").is_some(),
                            outdated: false,
                            comments: replies,
                        }),
                        None => detail.comments.extend(replies),
                    }
                }
                detail.comments.sort_by_key(|c| c.created_ms);
            }
            if let Ok(statuses) = statuses {
                detail.checks = arr(&statuses, "values")
                    .iter()
                    .map(|c| Check {
                        name: s(c, "name"),
                        group: s(c, "key"),
                        state: match s(c, "state").as_str() {
                            "SUCCESSFUL" => CheckState::Passed,
                            "FAILED" => CheckState::Failed,
                            "INPROGRESS" => CheckState::Running,
                            "STOPPED" => CheckState::Cancelled,
                            _ => CheckState::Queued,
                        },
                        started_ms: time(c, "created_on"),
                        finished_ms: time(c, "updated_on"),
                        url: s(c, "url"),
                        ..Default::default()
                    })
                    .collect();
                for c in &detail.checks {
                    detail.pr.checks.add(c.state);
                }
            }
            if let Ok(commits) = commits {
                detail.commits = arr(&commits, "values")
                    .iter()
                    .rev()
                    .map(|c| PrCommit {
                        sha: s(c, "hash"),
                        title: s(c, "message").lines().next().unwrap_or_default().to_owned(),
                        author: s(c, "author/user/display_name"),
                        committed_ms: time(c, "date"),
                    })
                    .collect();
            }
            Ok(detail)
        })
    }

    fn merge(&self, req: MergeRequest) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if req.auto {
                return Err(ForgeError::NotConfigured("Bitbucket has no auto-merge Orbit can turn on; merge once checks pass.".into()));
            }
            let strategy = match req.method {
                MergeMethod::Merge => "merge_commit",
                MergeMethod::Squash => "squash",
                MergeMethod::Rebase => "rebase_merge",
            };
            let body = format!(r#"{{"merge_strategy":"{strategy}","close_source_branch":{}}}"#, req.delete_branch && !req.cross_repo);
            self.api.json("POST", &self.path(&format!("pullrequests/{}/merge", req.number)), Some(body)).await.map(drop)
        })
    }

    fn disable_auto_merge(&self, _: u64) -> BoxFuture<'_, ()> {
        super::unsupported(ForgeKind::Bitbucket)
    }

    fn failed_log(&self, _: &Check) -> BoxFuture<'_, String> {
        Box::pin(async { Ok(String::new()) })
    }

    fn pr_ref(&self, number: u64) -> String {
        format!("refs/pull-requests/{number}/from")
    }

    fn diff(&self, number: u64) -> BoxFuture<'_, String> {
        Box::pin(async move { self.api.text(&self.path(&format!("pullrequests/{number}/diff")), "text/plain").await })
    }

    fn submit_review(&self, number: u64, review: ReviewSubmission) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            for c in &review.comments {
                self.comment(number, &c.body, Some((&c.path, c.line)), None).await?;
            }
            if !review.body.trim().is_empty() {
                self.comment(number, &review.body, None, None).await?;
            }
            let action = match review.event {
                ReviewEvent::Approve => "approve",
                ReviewEvent::RequestChanges => "request-changes",
                ReviewEvent::Comment => return Ok(()),
            };
            self.api.json("POST", &self.path(&format!("pullrequests/{number}/{action}")), None).await.map(drop)
        })
    }

    fn job_log(&self, _: &Check) -> BoxFuture<'_, String> {
        super::unsupported(ForgeKind::Bitbucket)
    }

    fn rerun(&self, _: Vec<Check>, _: bool) -> BoxFuture<'_, ()> {
        super::unsupported(ForgeKind::Bitbucket)
    }

    fn update(&self, number: u64, action: PrAction, head: String) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let pr = self.path(&format!("pullrequests/{number}"));
            match action {
                PrAction::Close => self.api.json("POST", &format!("{pr}/decline"), None).await.map(drop),
                PrAction::MarkDraft => self.api.json("PUT", &pr, Some(r#"{"draft":true}"#.into())).await.map(drop),
                PrAction::MarkReady => self.api.json("PUT", &pr, Some(r#"{"draft":false}"#.into())).await.map(drop),
                PrAction::DeleteBranch => {
                    match self.api.json("DELETE", &self.path(&format!("refs/branches/{}", super::gitlab::encode(&head))), None).await {
                        Err(ForgeError::NotFound(_)) => Ok(()),
                        other => other.map(drop),
                    }
                }
                PrAction::Reopen | PrAction::UpdateBranch | PrAction::RebaseBranch => {
                    Err(ForgeError::NotConfigured("Bitbucket does this from the pull request’s page.".into()))
                }
            }
        })
    }

    fn edit(&self, number: u64, edit: PrEdit) -> BoxFuture<'_, Option<String>> {
        Box::pin(async move {
            let pr = self.path(&format!("pullrequests/{number}"));
            match edit {
                PrEdit::Describe { title, body } => {
                    let payload = format!(r#"{{"title":{},"description":{}}}"#, quote(title.trim()), quote(&body));
                    self.api.json("PUT", &pr, Some(payload)).await.map(|_| None)
                }
                PrEdit::Comment { body } => self.comment(number, &body, None, None).await.map(|_| None),
                PrEdit::Reply { thread, body } => self.comment(number, &body, None, Some(&thread)).await.map(|_| None),
                PrEdit::EditComment { id, body } => {
                    let payload = format!(r#"{{"content":{{"raw":{}}}}}"#, quote(&body));
                    self.api.json("PUT", &format!("{pr}/comments/{id}"), Some(payload)).await.map(|_| None)
                }
                PrEdit::Resolve { thread, resolved } => {
                    let method = if resolved { "POST" } else { "DELETE" };
                    self.api.json(method, &format!("{pr}/comments/{thread}/resolve"), None).await.map(|_| None)
                }
                _ => Err(ForgeError::Unsupported(ForgeKind::Bitbucket)),
            }
        })
    }

    fn open(&self, request: OpenRequest) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let destination =
                if request.base.is_empty() { String::new() } else { format!(r#","destination":{{"branch":{{"name":{}}}}}"#, quote(&request.base)) };
            let payload = format!(
                r#"{{"title":{},"description":{},"draft":{},"source":{{"branch":{{"name":{}}}}}{destination}}}"#,
                quote(request.title.trim()),
                quote(&request.body),
                request.draft,
                quote(&request.head)
            );
            let v = self.api.json("POST", &self.path("pullrequests"), Some(payload)).await?;
            Ok(s(&v, "links/html/href"))
        })
    }

    fn commit_diff(&self, sha: &str) -> BoxFuture<'_, String> {
        let path = self.path(&format!("diff/{sha}"));
        Box::pin(async move { self.api.text(&path, "text/plain").await })
    }
}

pub(crate) fn parse_pr(v: &Value) -> PullRequest {
    let state = match (s(v, "state").as_str(), b(v, "draft")) {
        ("MERGED", _) => PrState::Merged,
        ("DECLINED" | "SUPERSEDED", _) => PrState::Closed,
        (_, true) => PrState::Draft,
        _ => PrState::Open,
    };
    let approved = arr(v, "participants").iter().any(|p| b(p, "approved"));
    let changes = arr(v, "participants").iter().any(|p| s(p, "state") == "changes_requested");
    PullRequest {
        number: u(v, "id"),
        title: s(v, "title"),
        author: s(v, "author/display_name"),
        state,
        head: s(v, "source/branch/name"),
        base: s(v, "destination/branch/name"),
        url: s(v, "links/html/href"),
        created_ms: time(v, "created_on"),
        updated_ms: time(v, "updated_on"),
        review: if changes {
            ReviewDecision::ChangesRequested
        } else if approved {
            ReviewDecision::Approved
        } else {
            ReviewDecision::None
        },
        cross_repo: s(v, "source/repository/full_name") != s(v, "destination/repository/full_name"),
        requested: arr(v, "reviewers").iter().map(|r| s(r, "display_name")).collect(),
        mergeable: if state == PrState::Draft { Mergeability::Draft } else { Mergeability::Unknown },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_request_reads_with_its_review() {
        let v: Value = sonic_rs::from_str(
            r#"{"id":4,"title":"Fix","state":"OPEN","draft":false,"author":{"display_name":"Ana"},
            "source":{"branch":{"name":"fix"},"repository":{"full_name":"team/app"}},
            "destination":{"branch":{"name":"main"},"repository":{"full_name":"team/app"}},
            "links":{"html":{"href":"https://bitbucket.org/team/app/pull-requests/4"}},
            "participants":[{"approved":true,"state":"approved"}]}"#,
        )
        .unwrap();
        let pr = parse_pr(&v);
        assert_eq!((pr.number, pr.state, pr.review, pr.cross_repo), (4, PrState::Open, ReviewDecision::Approved, false));
    }
}
