//! Forgejo and Gitea (Codeberg and self-hosted) through their REST API
//! (`/api/v1`) with a token: one saved in Settings, else the one `tea`
//! keeps for the server.

use orbit_proto::*;
use sonic_rs::Value;

use super::json::{self, arr, b, quote, s, time, u};
use super::rest::Rest;
use super::{BoxFuture, ForgeError, ForgeHost, IssueTracker, MergeRequest, OpenRequest, ReviewSubmission};

pub(crate) struct Gitea {
    pub repo: ForgeRepo,
    pub api: Rest,
}

impl Gitea {
    pub fn new(repo: ForgeRepo, token: String) -> Self {
        let base = format!("https://{}/api/v1", repo.host);
        Self::with_base(repo, token, base)
    }

    pub fn with_base(repo: ForgeRepo, token: String, base: String) -> Self {
        let api = Rest { base, auth: format!("token {token}"), host: repo.host.clone(), name: "Forgejo" };
        Self { repo, api }
    }

    fn path(&self, rest: &str) -> String {
        format!("repos/{}/{rest}", self.repo.path)
    }

    async fn me(&self) -> Result<String, ForgeError> {
        Ok(s(&self.api.get("user").await?, "login"))
    }

    /// Label ids by name.
    async fn label_ids(&self, names: &[String]) -> Result<Vec<u64>, ForgeError> {
        let labels = self.api.get(&self.path("labels?limit=200")).await?;
        names
            .iter()
            .map(|n| {
                json::items(&labels)
                    .iter()
                    .find(|l| s(l, "name").eq_ignore_ascii_case(n.trim()))
                    .map(|l| u(l, "id"))
                    .ok_or_else(|| ForgeError::NotFound(format!("The repository has no label {n}.")))
            })
            .collect()
    }

    async fn labels(&self, number: &str, add: &[String], remove: &[String]) -> Result<(), ForgeError> {
        if !add.is_empty() {
            let ids = self.label_ids(add).await?;
            let body = format!(r#"{{"labels":[{}]}}"#, ids.iter().map(u64::to_string).collect::<Vec<_>>().join(","));
            self.api.json("POST", &self.path(&format!("issues/{number}/labels")), Some(body)).await?;
        }
        for id in self.label_ids(remove).await? {
            self.api.json("DELETE", &self.path(&format!("issues/{number}/labels/{id}")), None).await?;
        }
        Ok(())
    }

    async fn checks(&self, sha: &str) -> Vec<Check> {
        if sha.is_empty() {
            return Vec::new();
        }
        let Ok(v) = self.api.get(&self.path(&format!("commits/{sha}/status"))).await else { return Vec::new() };
        arr(&v, "statuses")
            .iter()
            .map(|c| Check {
                name: s(c, "context"),
                group: String::new(),
                state: status_state(&s(c, "status")),
                started_ms: time(c, "created_at"),
                finished_ms: time(c, "updated_at"),
                url: s(c, "target_url"),
                job: String::new(),
                required: false,
            })
            .collect()
    }
}

pub(crate) fn status_state(state: &str) -> CheckState {
    match state {
        "success" => CheckState::Passed,
        "failure" | "error" => CheckState::Failed,
        "pending" => CheckState::Running,
        "warning" => CheckState::Neutral,
        _ => CheckState::Queued,
    }
}

impl ForgeHost for Gitea {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Gitea
    }

    fn auth(&self) -> BoxFuture<'_, ForgeAuth> {
        Box::pin(async move { Ok(ForgeAuth::Ready { account: self.me().await? }) })
    }

    fn pull_requests(&self, filter: PrFilter, limit: u32) -> BoxFuture<'_, Vec<PullRequest>> {
        Box::pin(async move {
            let state = match filter {
                PrFilter::Merged | PrFilter::Closed => "closed",
                _ => "open",
            };
            let me = if matches!(filter, PrFilter::Mine | PrFilter::Authored | PrFilter::Assigned | PrFilter::ReviewRequested) {
                self.me().await?
            } else {
                String::new()
            };
            let mut prs = Vec::new();
            let mut page = 1;
            while (prs.len() as u32) < limit {
                let v = self.api.get(&self.path(&format!("pulls?state={state}&sort=recentupdate&limit=50&page={page}"))).await?;
                let batch = json::items(&v);
                let done = batch.len() < 50;
                prs.extend(batch.iter().map(parse_pr));
                if done {
                    break;
                }
                page += 1;
            }
            prs.retain(|p| match filter {
                PrFilter::Merged => p.state == PrState::Merged,
                PrFilter::Closed => p.state == PrState::Closed,
                PrFilter::Authored => p.author == me,
                PrFilter::Assigned => p.assignees.contains(&me),
                PrFilter::ReviewRequested => p.requested.contains(&me),
                PrFilter::Mine => p.author == me || p.assignees.contains(&me) || p.requested.contains(&me),
                PrFilter::Open => true,
            });
            prs.truncate(limit as usize);
            Ok(prs)
        })
    }

    fn pull_request_for_branch(&self, branch: &str) -> BoxFuture<'_, Option<PullRequest>> {
        let branch = branch.to_owned();
        Box::pin(async move {
            let v = self.api.get(&self.path("pulls?state=all&sort=recentupdate&limit=50")).await?;
            let mut prs: Vec<PullRequest> = json::items(&v).iter().map(parse_pr).filter(|p| p.head == branch && !p.cross_repo).collect();
            prs.sort_by_key(|p| (!p.state.is_open(), std::cmp::Reverse(p.updated_ms)));
            Ok(prs.into_iter().next())
        })
    }

    fn pull_request(&self, number: u64) -> BoxFuture<'_, PullRequestDetail> {
        Box::pin(async move {
            let pr = self.api.get(&self.path(&format!("pulls/{number}")));
            let comments = self.api.get(&self.path(&format!("issues/{number}/comments")));
            let reviews = self.api.get(&self.path(&format!("pulls/{number}/reviews")));
            let repo = self.api.get(&format!("repos/{}", self.repo.path));
            let commits = self.api.get(&self.path(&format!("pulls/{number}/commits?limit=100")));
            let (pr, comments, reviews, repo, commits) = tokio::join!(pr, comments, reviews, repo, commits);
            let v = pr?;
            let mut detail = parse_pr_detail(&v);
            detail.comments = comments.map(|c| parse_comments(&c)).unwrap_or_default();
            detail.reviews = reviews.map(|r| parse_reviews(&r)).unwrap_or_default();
            if let Ok(repo) = repo {
                detail.merge_methods = [
                    (MergeMethod::Squash, "allow_squash_merge"),
                    (MergeMethod::Merge, "allow_merge_commits"),
                    (MergeMethod::Rebase, "allow_rebase"),
                ]
                .into_iter()
                .filter(|(_, key)| json::at(&repo, key).is_none() || b(&repo, key))
                .map(|(m, _)| m)
                .collect();
            }
            if let Ok(commits) = commits {
                detail.commits = json::items(&commits)
                    .iter()
                    .map(|c| PrCommit {
                        sha: s(c, "sha"),
                        title: s(c, "commit/message").lines().next().unwrap_or_default().to_owned(),
                        author: s(c, "commit/author/name"),
                        committed_ms: time(c, "commit/author/date"),
                    })
                    .collect();
            }
            detail.checks = self.checks(&detail.head_sha).await;
            for c in &detail.checks {
                detail.pr.checks.add(c.state);
            }
            Ok(detail)
        })
    }

    fn merge(&self, req: MergeRequest) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let how = match req.method {
                MergeMethod::Merge => "merge",
                MergeMethod::Squash => "squash",
                MergeMethod::Rebase => "rebase",
            };
            let mut body = format!(r#"{{"Do":"{how}","delete_branch_after_merge":{}"#, req.delete_branch && !req.cross_repo);
            if req.auto {
                body.push_str(r#","merge_when_checks_succeed":true"#);
            }
            if !req.head_sha.is_empty() {
                body.push_str(&format!(r#","head_commit_id":{}"#, quote(&req.head_sha)));
            }
            body.push('}');
            self.api.json("POST", &self.path(&format!("pulls/{}/merge", req.number)), Some(body)).await.map(drop)
        })
    }

    fn disable_auto_merge(&self, number: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.api.json("DELETE", &self.path(&format!("pulls/{number}/merge")), None).await.map(drop) })
    }

    fn failed_log(&self, _: &Check) -> BoxFuture<'_, String> {
        Box::pin(async { Ok(String::new()) })
    }

    fn pr_ref(&self, number: u64) -> String {
        format!("refs/pull/{number}/head")
    }

    fn diff(&self, number: u64) -> BoxFuture<'_, String> {
        Box::pin(async move { self.api.text(&self.path(&format!("pulls/{number}.diff")), "text/plain").await })
    }

    fn submit_review(&self, number: u64, review: ReviewSubmission) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let event = match review.event {
                ReviewEvent::Comment => "COMMENT",
                ReviewEvent::Approve => "APPROVED",
                ReviewEvent::RequestChanges => "REQUEST_CHANGES",
            };
            let comments: Vec<String> = review
                .comments
                .iter()
                .map(|c| {
                    let side = if c.old_side { "old_position" } else { "new_position" };
                    format!(r#"{{"path":{},"body":{},"{side}":{}}}"#, quote(&c.path), quote(&c.body), c.line)
                })
                .collect();
            let body = format!(
                r#"{{"event":"{event}","body":{},"commit_id":{},"comments":[{}]}}"#,
                quote(&review.body),
                quote(&review.head_sha),
                comments.join(",")
            );
            self.api.json("POST", &self.path(&format!("pulls/{number}/reviews")), Some(body)).await.map(drop)
        })
    }

    fn job_log(&self, _: &Check) -> BoxFuture<'_, String> {
        super::unsupported(ForgeKind::Gitea)
    }

    fn rerun(&self, _: Vec<Check>, _: bool) -> BoxFuture<'_, ()> {
        super::unsupported(ForgeKind::Gitea)
    }

    fn update(&self, number: u64, action: PrAction, head: String) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let pr = self.path(&format!("pulls/{number}"));
            let patch = |body: String| self.api.json("PATCH", &pr, Some(body));
            match action {
                PrAction::Close => patch(r#"{"state":"closed"}"#.into()).await.map(drop),
                PrAction::Reopen => patch(r#"{"state":"open"}"#.into()).await.map(drop),
                PrAction::UpdateBranch => self.api.json("POST", &format!("{pr}/update?style=merge"), None).await.map(drop),
                PrAction::RebaseBranch => self.api.json("POST", &format!("{pr}/update?style=rebase"), None).await.map(drop),
                PrAction::MarkReady | PrAction::MarkDraft => {
                    let title = s(&self.api.get(&pr).await?, "title");
                    let bare = strip_wip(&title).to_owned();
                    let title = if action == PrAction::MarkDraft { format!("WIP: {bare}") } else { bare };
                    patch(format!(r#"{{"title":{}}}"#, quote(&title))).await.map(drop)
                }
                PrAction::DeleteBranch => match self.api.json("DELETE", &self.path(&format!("branches/{head}")), None).await {
                    Err(ForgeError::NotFound(_)) => Ok(()),
                    other => other.map(drop),
                },
            }
        })
    }

    fn edit(&self, number: u64, edit: PrEdit) -> BoxFuture<'_, Option<String>> {
        Box::pin(async move {
            let n = number.to_string();
            match edit {
                PrEdit::Describe { title, body } => {
                    let body = format!(r#"{{"title":{},"body":{}}}"#, quote(title.trim()), quote(&body));
                    self.api.json("PATCH", &self.path(&format!("pulls/{n}")), Some(body)).await.map(|_| None)
                }
                PrEdit::Comment { body } => {
                    let body = format!(r#"{{"body":{}}}"#, quote(&body));
                    self.api.json("POST", &self.path(&format!("issues/{n}/comments")), Some(body)).await.map(|_| None)
                }
                PrEdit::Labels { add, remove } => self.labels(&n, &add, &remove).await.map(|_| None),
                PrEdit::RequestReviewers { reviewers } => {
                    let list: Vec<String> = reviewers.iter().map(|r| quote(r.trim().trim_start_matches('@'))).collect();
                    let body = format!(r#"{{"reviewers":[{}]}}"#, list.join(","));
                    self.api.json("POST", &self.path(&format!("pulls/{n}/requested_reviewers")), Some(body)).await.map(|_| None)
                }
                PrEdit::React { reaction } => {
                    let body = format!(r#"{{"content":"{}"}}"#, reaction.github());
                    self.api.json("POST", &self.path(&format!("issues/{n}/reactions")), Some(body)).await.map(|_| None)
                }
                PrEdit::EditComment { id, body } => {
                    let body = format!(r#"{{"body":{}}}"#, quote(&body));
                    self.api.json("PATCH", &self.path(&format!("issues/comments/{id}")), Some(body)).await.map(|_| None)
                }
                PrEdit::ReactComment { id, reaction } => {
                    let body = format!(r#"{{"content":"{}"}}"#, reaction.github());
                    self.api.json("POST", &self.path(&format!("issues/comments/{id}/reactions")), Some(body)).await.map(|_| None)
                }
                PrEdit::MaintainerEdits { allow } => {
                    let body = format!(r#"{{"allow_maintainer_edit":{allow}}}"#);
                    self.api.json("PATCH", &self.path(&format!("pulls/{n}")), Some(body)).await.map(|_| None)
                }
                PrEdit::Revert | PrEdit::Reply { .. } | PrEdit::Resolve { .. } => Err(ForgeError::Unsupported(ForgeKind::Gitea)),
            }
        })
    }

    fn candidates(&self, kind: CandidateKind) -> BoxFuture<'_, Vec<PickerItem>> {
        Box::pin(async move {
            if kind == CandidateKind::Labels {
                let v = self.api.get(&self.path("labels?limit=200")).await?;
                return Ok(json::items(&v)
                    .iter()
                    .map(|l| PickerItem { name: s(l, "name"), detail: s(l, "description"), color: s(l, "color").trim_start_matches('#').to_owned() })
                    .collect());
            }
            let v = self.api.get(&self.path("assignees")).await?;
            Ok(json::items(&v).iter().map(|p| PickerItem { name: s(p, "login"), detail: s(p, "full_name"), color: String::new() }).collect())
        })
    }

    fn retarget(&self, number: u64, base: &str) -> BoxFuture<'_, ()> {
        let body = format!(r#"{{"base":{}}}"#, quote(base));
        Box::pin(async move { self.api.json("PATCH", &self.path(&format!("pulls/{number}")), Some(body)).await.map(drop) })
    }

    fn commit_diff(&self, sha: &str) -> BoxFuture<'_, String> {
        let path = self.path(&format!("git/commits/{sha}.diff"));
        Box::pin(async move { self.api.text(&path, "text/plain").await })
    }

    fn open(&self, request: OpenRequest) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let base = if request.base.is_empty() {
                s(&self.api.get(&format!("repos/{}", self.repo.path)).await?, "default_branch")
            } else {
                request.base.clone()
            };
            let title = if request.draft { format!("WIP: {}", request.title.trim()) } else { request.title.trim().to_owned() };
            let body = format!(r#"{{"head":{},"base":{},"title":{},"body":{}}}"#, quote(&request.head), quote(&base), quote(&title), quote(&request.body));
            let v = self.api.json("POST", &self.path("pulls"), Some(body)).await?;
            Ok(s(&v, "html_url"))
        })
    }
}

impl IssueTracker for Gitea {
    fn kind(&self) -> TrackerKind {
        TrackerKind::Forgejo
    }

    fn issues(&self, query: &IssueQuery) -> BoxFuture<'_, Vec<Issue>> {
        let query = query.clone();
        Box::pin(async move {
            let state = match query.state {
                IssueStateFilter::Open => "open",
                IssueStateFilter::Closed => "closed",
                IssueStateFilter::All => "all",
            };
            let limit = super::limit_or_page(query.limit).min(50);
            let mut path = format!("issues?type=issues&state={state}&limit={limit}");
            if !query.text.is_empty() {
                path.push_str(&format!("&q={}", super::gitlab::encode(&query.text)));
            }
            if !query.labels.is_empty() {
                path.push_str(&format!("&labels={}", super::gitlab::encode(&query.labels.join(","))));
            }
            let me = if query.assignee == "@me" || query.author == "@me" { self.me().await? } else { String::new() };
            let who = |name: &str| if name == "@me" { me.clone() } else { name.trim_start_matches('@').to_owned() };
            if !query.assignee.is_empty() {
                path.push_str(&format!("&assigned_by={}", super::gitlab::encode(&who(&query.assignee))));
            }
            if !query.author.is_empty() {
                path.push_str(&format!("&created_by={}", super::gitlab::encode(&who(&query.author))));
            }
            let v = self.api.get(&self.path(&path)).await?;
            Ok(json::items(&v).iter().map(parse_issue).collect())
        })
    }

    fn issue(&self, key: &str) -> BoxFuture<'_, IssueDetail> {
        let n = key.trim_start_matches('#').to_owned();
        Box::pin(async move {
            let issue = self.api.get(&self.path(&format!("issues/{n}")));
            let comments = self.api.get(&self.path(&format!("issues/{n}/comments")));
            let timeline = self.api.get(&self.path(&format!("issues/{n}/timeline?limit=100")));
            let (issue, comments, timeline) = tokio::join!(issue, comments, timeline);
            let issue = issue?;
            let (events, linked) = timeline.map(|t| parse_timeline(&t)).unwrap_or_default();
            Ok(IssueDetail {
                body: s(&issue, "body"),
                comments: comments.map(|c| parse_comments(&c)).unwrap_or_default(),
                assignees: arr(&issue, "assignees").iter().map(|a| s(a, "login")).collect(),
                issue: parse_issue(&issue),
                events,
                linked,
                ..Default::default()
            })
        })
    }

    fn edit(&self, key: &str, edit: IssueEdit) -> BoxFuture<'_, ()> {
        let n = key.trim_start_matches('#').to_owned();
        Box::pin(async move {
            let issue = self.path(&format!("issues/{n}"));
            match edit {
                IssueEdit::Comment { body } => {
                    self.api.json("POST", &format!("{issue}/comments"), Some(format!(r#"{{"body":{}}}"#, quote(&body)))).await.map(drop)
                }
                IssueEdit::Describe { title, body } => {
                    let body = format!(r#"{{"title":{},"body":{}}}"#, quote(title.trim()), quote(&body));
                    self.api.json("PATCH", &issue, Some(body)).await.map(drop)
                }
                IssueEdit::Close => self.api.json("PATCH", &issue, Some(r#"{"state":"closed"}"#.into())).await.map(drop),
                IssueEdit::Reopen => self.api.json("PATCH", &issue, Some(r#"{"state":"open"}"#.into())).await.map(drop),
                IssueEdit::Labels { add, remove } => self.labels(&n, &add, &remove).await,
                IssueEdit::Assignees { add, remove } => {
                    let current = self.api.get(&issue).await?;
                    let me = if add.iter().chain(&remove).any(|a| a.trim() == "@me") { self.me().await? } else { String::new() };
                    let who = |name: &String| if name.trim() == "@me" { me.clone() } else { name.trim().trim_start_matches('@').to_owned() };
                    let mut people: Vec<String> = arr(&current, "assignees").iter().map(|a| s(a, "login")).collect();
                    for name in add.iter().map(who) {
                        if !people.contains(&name) {
                            people.push(name);
                        }
                    }
                    let removed: Vec<String> = remove.iter().map(who).collect();
                    people.retain(|p| !removed.contains(p));
                    let list: Vec<String> = people.iter().map(|p| quote(p)).collect();
                    self.api.json("PATCH", &issue, Some(format!(r#"{{"assignees":[{}]}}"#, list.join(",")))).await.map(drop)
                }
                IssueEdit::React { reaction } => {
                    let body = format!(r#"{{"content":"{}"}}"#, reaction.github());
                    self.api.json("POST", &format!("{issue}/reactions"), Some(body)).await.map(drop)
                }
                IssueEdit::EditComment { id, body } => {
                    let body = format!(r#"{{"body":{}}}"#, quote(&body));
                    self.api.json("PATCH", &self.path(&format!("issues/comments/{id}")), Some(body)).await.map(drop)
                }
                IssueEdit::ReactComment { id, reaction } => {
                    let body = format!(r#"{{"content":"{}"}}"#, reaction.github());
                    self.api.json("POST", &self.path(&format!("issues/comments/{id}/reactions")), Some(body)).await.map(drop)
                }
                IssueEdit::Transition { .. } | IssueEdit::InternalNote { .. } => {
                    Err(ForgeError::NotConfigured("Forgejo issues are open or closed; close or reopen it instead.".into()))
                }
            }
        })
    }

    fn create(&self, issue: NewIssue) -> BoxFuture<'_, (String, String)> {
        Box::pin(async move {
            let labels = self.label_ids(&issue.labels).await?;
            let me = if issue.assignees.iter().any(|a| a.trim() == "@me") { self.me().await? } else { String::new() };
            let people: Vec<String> =
                issue.assignees.iter().map(|a| quote(if a.trim() == "@me" { &me } else { a.trim().trim_start_matches('@') })).collect();
            let body = format!(
                r#"{{"title":{},"body":{},"labels":[{}],"assignees":[{}]}}"#,
                quote(&issue.title),
                quote(&issue.body),
                labels.iter().map(u64::to_string).collect::<Vec<_>>().join(","),
                people.join(",")
            );
            let v = self.api.json("POST", &self.path("issues"), Some(body)).await?;
            Ok((format!("#{}", u(&v, "number")), s(&v, "html_url")))
        })
    }
}

fn strip_wip(title: &str) -> &str {
    for prefix in ["WIP:", "[WIP]", "Draft:", "[Draft]"] {
        if let Some(rest) = title.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    title
}

pub(crate) fn parse_pr(v: &Value) -> PullRequest {
    let title = s(v, "title");
    let draft = b(v, "draft") || strip_wip(&title).len() != title.len();
    let state = match (s(v, "state").as_str(), b(v, "merged")) {
        (_, true) => PrState::Merged,
        ("closed", _) => PrState::Closed,
        _ if draft => PrState::Draft,
        _ => PrState::Open,
    };
    PullRequest {
        number: u(v, "number"),
        title,
        author: s(v, "user/login"),
        state,
        head: s(v, "head/ref"),
        base: s(v, "base/ref"),
        url: s(v, "html_url"),
        created_ms: time(v, "created_at"),
        updated_ms: time(v, "updated_at"),
        checks: ChecksSummary::default(),
        review: ReviewDecision::None,
        additions: u(v, "additions") as u32,
        deletions: u(v, "deletions") as u32,
        labels: arr(v, "labels").iter().map(|l| s(l, "name")).collect(),
        cross_repo: s(v, "head/repo/full_name") != s(v, "base/repo/full_name") && !s(v, "head/repo/full_name").is_empty(),
        requested: arr(v, "requested_reviewers").iter().map(|r| s(r, "login")).collect(),
        assignees: arr(v, "assignees").iter().map(|r| s(r, "login")).collect(),
        mergeable: match (state, json::at(v, "mergeable").map(|_| b(v, "mergeable"))) {
            (PrState::Draft, _) => Mergeability::Draft,
            (_, Some(true)) => Mergeability::Clean,
            (_, Some(false)) => Mergeability::Conflicting,
            _ => Mergeability::Unknown,
        },
    }
}

pub(crate) fn parse_pr_detail(v: &Value) -> PullRequestDetail {
    let pr = parse_pr(v);
    PullRequestDetail {
        body: s(v, "body"),
        head_sha: s(v, "head/sha"),
        mergeable: pr.mergeable,
        changed_files: u(v, "changed_files") as u32,
        maintainer_can_modify: b(v, "allow_maintainer_edit"),
        auto_merge: None,
        pr,
        ..Default::default()
    }
}

pub(crate) fn parse_comments(v: &Value) -> Vec<Comment> {
    json::items(v)
        .iter()
        .map(|c| Comment {
            author: s(c, "user/login"),
            body: s(c, "body"),
            created_ms: time(c, "created_at"),
            id: u(c, "id").to_string(),
            ..Default::default()
        })
        .collect()
}

fn parse_reviews(v: &Value) -> Vec<Review> {
    json::items(v)
        .iter()
        .map(|r| Review {
            author: s(r, "user/login"),
            state: match s(r, "state").as_str() {
                "APPROVED" => ReviewState::Approved,
                "REQUEST_CHANGES" => ReviewState::ChangesRequested,
                "PENDING" => ReviewState::Pending,
                _ => ReviewState::Commented,
            },
            body: s(r, "body"),
            submitted_ms: time(r, "submitted_at"),
        })
        .collect()
}

pub(crate) fn parse_issue(v: &Value) -> Issue {
    let closed = s(v, "state") == "closed";
    Issue {
        tracker: TrackerKind::Forgejo,
        key: format!("#{}", u(v, "number")),
        title: s(v, "title"),
        state: if closed { IssueState::Closed } else { IssueState::Open },
        status: if closed { "Closed".into() } else { "Open".into() },
        author: s(v, "user/login"),
        assignee: arr(v, "assignees").first().map(|a| s(a, "login")),
        labels: arr(v, "labels").iter().map(|l| s(l, "name")).collect(),
        url: s(v, "html_url"),
        updated_ms: time(v, "updated_at"),
        comments: u(v, "comments") as u32,
        branch: None,
    }
}

/// Events and linked pull requests from an issue's timeline.
pub(crate) fn parse_timeline(v: &Value) -> (Vec<IssueEvent>, Vec<LinkedPullRequest>) {
    let mut events = Vec::new();
    let mut linked = Vec::new();
    for e in json::items(v) {
        let actor = s(e, "user/login");
        let at_ms = time(e, "created_at");
        let (kind, subject) = match s(e, "type").as_str() {
            "close" => (IssueEventKind::Closed, String::new()),
            "reopen" => (IssueEventKind::Reopened, String::new()),
            "change_title" => (IssueEventKind::Renamed, s(e, "new_title")),
            "label" if s(e, "body") == "1" => (IssueEventKind::Labeled, s(e, "label/name")),
            "label" => (IssueEventKind::Unlabeled, s(e, "label/name")),
            "assignees" if b(e, "removed_assignee") => (IssueEventKind::Unassigned, s(e, "assignee/login")),
            "assignees" => (IssueEventKind::Assigned, s(e, "assignee/login")),
            "commit_ref" => (IssueEventKind::Referenced, s(e, "ref_commit_sha").chars().take(7).collect()),
            "pull_ref" | "issue_ref" => {
                if let Some(pr) = json::at(e, "ref_issue").filter(|i| json::at(i, "pull_request").is_some()) {
                    linked.push(LinkedPullRequest {
                        number: u(pr, "number"),
                        title: s(pr, "title"),
                        url: s(pr, "html_url"),
                        state: if s(pr, "state") == "closed" { PrState::Closed } else { PrState::Open },
                        closes: s(e, "type") == "pull_ref",
                    });
                }
                continue;
            }
            _ => continue,
        };
        events.push(IssueEvent { kind, actor, subject, at_ms });
    }
    (events, linked)
}

/// The token `tea` keeps for `host` (`~/.config/tea/config.yml`), so a
/// signed-in `tea` needs nothing more.
pub(crate) fn cli_token(host: &str) -> Option<String> {
    let config = dirs::config_dir()?.join("tea").join("config.yml");
    let text = std::fs::read_to_string(config).ok()?;
    tea_token(&text, host)
}

/// Reads `logins: - url: …  token: …` from tea's YAML without a YAML
/// parser: the token of the login whose url names `host`.
pub(crate) fn tea_token(text: &str, host: &str) -> Option<String> {
    let mut url = String::new();
    let mut token = String::new();
    let mut found = None;
    let mut flush = |url: &mut String, token: &mut String| {
        if found.is_none() && !token.is_empty() && super::remote::parse_host(url).is_some_and(|h| h.eq_ignore_ascii_case(host)) {
            found = Some(token.clone());
        }
        url.clear();
        token.clear();
    };
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("- ") {
            flush(&mut url, &mut token);
        }
        let entry = trimmed.trim_start_matches("- ");
        if let Some((key, value)) = entry.split_once(':') {
            let value = value.trim().trim_matches('"').trim_matches('\'').to_owned();
            match key.trim() {
                "url" => url = value,
                "token" => token = value,
                _ => {}
            }
        }
    }
    flush(&mut url, &mut token);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tea_logins_give_the_host_token() {
        let config = "logins:\n- name: codeberg\n  url: https://codeberg.org\n  token: abc123\n  default: true\n- name: work\n  url: \"https://git.acme.dev/\"\n  token: xyz\n";
        assert_eq!(tea_token(config, "codeberg.org").as_deref(), Some("abc123"));
        assert_eq!(tea_token(config, "git.acme.dev").as_deref(), Some("xyz"));
        assert_eq!(tea_token(config, "gitea.com"), None);
    }

    #[test]
    fn drafts_merges_and_forks_read_from_a_pull() {
        let v: Value = sonic_rs::from_str(
            r#"{"number":3,"title":"WIP: Faster","state":"open","merged":false,"user":{"login":"ana"},
            "head":{"ref":"f","sha":"abc","repo":{"full_name":"ana/r"}},"base":{"ref":"main","repo":{"full_name":"org/r"}},
            "mergeable":true,"requested_reviewers":[{"login":"bo"}],"labels":[{"name":"perf"}]}"#,
        )
        .unwrap();
        let pr = parse_pr(&v);
        assert_eq!((pr.state, pr.cross_repo, pr.mergeable), (PrState::Draft, true, Mergeability::Draft));
        assert_eq!((pr.requested[0].as_str(), pr.labels[0].as_str()), ("bo", "perf"));
        assert_eq!(strip_wip("WIP: Faster"), "Faster");
    }
}
