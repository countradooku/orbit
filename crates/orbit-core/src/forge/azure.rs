//! Azure DevOps Repos (pull requests) and Boards (work items) through the
//! REST API: a personal access token saved in Settings, else the token of
//! the user's `az` sign-in.

use std::path::Path;
use std::time::Duration;

use orbit_proto::*;
use sonic_rs::{JsonValueTrait as _, Value};
use tokio::sync::Semaphore;

use super::json::{self, arr, b, quote, s, time, u};
use super::rest::{Rest, basic};
use super::{BoxFuture, ForgeError, ForgeHost, IssueTracker, MergeRequest, OpenRequest, ReviewSubmission, cli};

/// The resource id Azure DevOps tokens are issued for.
const RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";
const VERSION: &str = "api-version=7.1";
const NO_ONE: &str = "00000000-0000-0000-0000-000000000000";

pub(crate) enum Token {
    /// A personal access token.
    Pat(String),
    /// An Entra ID token from `az`.
    Bearer(String),
}

/// A token from `az account get-access-token` for Azure DevOps.
pub(crate) async fn az_token(explicit: Option<&Path>, permits: &Semaphore) -> Result<String, ForgeError> {
    let az = crate::provider::process::resolve_binary("az", explicit, &[]).ok_or(ForgeError::NeedsToken {
        kind: ForgeKind::AzureDevOps,
        host: "dev.azure.com".into(),
    })?;
    let args = ["account", "get-access-token", "--resource", RESOURCE, "--query", "accessToken", "-o", "tsv"].map(str::to_owned).to_vec();
    let cwd = std::env::temp_dir();
    let call = cli::Call { name: "az", program: &az, cwd: &cwd, args, stdin: None, timeout: Duration::from_secs(30), env: &[] };
    let out = cli::run(permits, call).await?;
    let token = out.stdout_text().trim().to_owned();
    if !out.ok() || token.is_empty() {
        return Err(ForgeError::SignedOut { program: "az".into(), fix: "az login".into() });
    }
    Ok(token)
}

pub(crate) struct Azure {
    /// `org`, `project`, `repo` from the path.
    org: String,
    project: String,
    name: String,
    pub api: Rest,
}

impl Azure {
    pub fn new(repo: ForgeRepo, token: Token) -> Self {
        let mut parts = repo.path.splitn(3, '/');
        let (org, project, name) =
            (parts.next().unwrap_or_default().to_owned(), parts.next().unwrap_or_default().to_owned(), parts.next().unwrap_or_default().to_owned());
        let base = format!("https://dev.azure.com/{org}");
        Self::with_base(repo, token, base, org, project, name)
    }

    pub fn with_base(repo: ForgeRepo, token: Token, base: String, org: String, project: String, name: String) -> Self {
        let auth = match token {
            Token::Pat(t) => basic("", &t),
            Token::Bearer(t) => format!("Bearer {t}"),
        };
        let api = Rest { base, auth, host: repo.host.clone(), name: "Azure DevOps" };
        Self { org, project, name, api }
    }

    /// Points the API at `base` (tests).
    pub fn based(mut self, base: Option<&str>) -> Self {
        if let Some(base) = base {
            self.api.base = base.to_owned();
        }
        self
    }

    fn git(&self, rest: &str) -> String {
        let sep = if rest.contains('?') { '&' } else { '?' };
        format!("{}/_apis/git/repositories/{}/{rest}{sep}{VERSION}", super::gitlab::encode(&self.project), super::gitlab::encode(&self.name))
    }

    fn wit(&self, rest: &str) -> String {
        let sep = if rest.contains('?') { '&' } else { '?' };
        let version = if rest.contains("/comments") { "api-version=7.1-preview.4" } else { VERSION };
        format!("{}/_apis/wit/{rest}{sep}{version}", super::gitlab::encode(&self.project))
    }

    fn web(&self, number: u64) -> String {
        format!("https://dev.azure.com/{}/{}/_git/{}/pullrequest/{number}", self.org, self.project, self.name)
    }

    /// The signed-in user's id and name.
    async fn me(&self) -> Result<(String, String), ForgeError> {
        let v = self.api.get(&format!("_apis/connectionData?{VERSION}-preview")).await?;
        Ok((s(&v, "authenticatedUser/id"), s(&v, "authenticatedUser/providerDisplayName")))
    }

    fn parse_pr(&self, v: &Value) -> PullRequest {
        let number = u(v, "pullRequestId");
        let state = match (s(v, "status").as_str(), b(v, "isDraft")) {
            ("completed", _) => PrState::Merged,
            ("abandoned", _) => PrState::Closed,
            (_, true) => PrState::Draft,
            _ => PrState::Open,
        };
        let votes: Vec<i64> = arr(v, "reviewers").iter().map(|r| json::at(r, "vote").and_then(|x| x.as_i64()).unwrap_or(0)).collect();
        let review = if votes.iter().any(|v| *v < 0) {
            ReviewDecision::ChangesRequested
        } else if votes.iter().any(|v| *v > 0) {
            ReviewDecision::Approved
        } else if votes.is_empty() {
            ReviewDecision::None
        } else {
            ReviewDecision::ReviewRequired
        };
        PullRequest {
            number,
            title: s(v, "title"),
            author: s(v, "createdBy/displayName"),
            state,
            head: s(v, "sourceRefName").trim_start_matches("refs/heads/").to_owned(),
            base: s(v, "targetRefName").trim_start_matches("refs/heads/").to_owned(),
            url: self.web(number),
            created_ms: time(v, "creationDate"),
            updated_ms: time(v, "creationDate").max(time(v, "closedDate")),
            review,
            labels: arr(v, "labels").iter().map(|l| s(l, "name")).collect(),
            cross_repo: json::at(v, "forkSource").is_some(),
            requested: arr(v, "reviewers").iter().filter(|r| json::at(r, "vote").and_then(|x| x.as_i64()) == Some(0)).map(|r| s(r, "displayName")).collect(),
            mergeable: match s(v, "mergeStatus").as_str() {
                "succeeded" => Mergeability::Clean,
                "conflicts" => Mergeability::Conflicting,
                "rejectedByPolicy" => Mergeability::Blocked,
                _ if state == PrState::Draft => Mergeability::Draft,
                _ => Mergeability::Unknown,
            },
            ..Default::default()
        }
    }

    async fn thread_comment(&self, number: u64, body: &str, context: Option<(&str, u32)>) -> Result<(), ForgeError> {
        let context = match context {
            Some((path, line)) => format!(
                r#","threadContext":{{"filePath":{},"rightFileStart":{{"line":{line},"offset":1}},"rightFileEnd":{{"line":{line},"offset":1}}}}"#,
                quote(&format!("/{}", path.trim_start_matches('/')))
            ),
            None => String::new(),
        };
        let payload = format!(r#"{{"comments":[{{"parentCommentId":0,"content":{},"commentType":1}}],"status":1{context}}}"#, quote(body));
        self.api.json("POST", &self.git(&format!("pullRequests/{number}/threads")), Some(payload)).await.map(drop)
    }

    async fn patch_work_item(&self, id: &str, ops: &[(&str, String)]) -> Result<Value, ForgeError> {
        let body: Vec<String> = ops.iter().map(|(path, value)| format!(r#"{{"op":"add","path":"{path}","value":{value}}}"#)).collect();
        let response = self.api.raw("PATCH", &self.wit(&format!("workitems/{id}")), Some(format!("[{}]", body.join(","))), "application/json-patch+json", "application/json").await?;
        json::parse(&response.body, "work item")
    }

    async fn work_item_states(&self, kind: &str) -> Vec<(String, String)> {
        let path = self.wit(&format!("workitemtypes/{}/states", super::gitlab::encode(kind)));
        match self.api.get(&path).await {
            Ok(v) => arr(&v, "value").iter().map(|st| (s(st, "name"), s(st, "category"))).collect(),
            Err(_) => Vec::new(),
        }
    }
}

impl ForgeHost for Azure {
    fn kind(&self) -> ForgeKind {
        ForgeKind::AzureDevOps
    }

    fn auth(&self) -> BoxFuture<'_, ForgeAuth> {
        Box::pin(async move { Ok(ForgeAuth::Ready { account: self.me().await?.1 }) })
    }

    fn pull_requests(&self, filter: PrFilter, limit: u32) -> BoxFuture<'_, Vec<PullRequest>> {
        Box::pin(async move {
            let status = match filter {
                PrFilter::Merged => "completed",
                PrFilter::Closed => "abandoned",
                _ => "active",
            };
            let mut query = format!("pullrequests?searchCriteria.status={status}&$top={limit}");
            match filter {
                PrFilter::Authored | PrFilter::Mine => query.push_str(&format!("&searchCriteria.creatorId={}", self.me().await?.0)),
                PrFilter::ReviewRequested | PrFilter::Assigned => query.push_str(&format!("&searchCriteria.reviewerId={}", self.me().await?.0)),
                _ => {}
            }
            let v = self.api.get(&self.git(&query)).await?;
            Ok(arr(&v, "value").iter().map(|p| self.parse_pr(p)).collect())
        })
    }

    fn pull_request_for_branch(&self, branch: &str) -> BoxFuture<'_, Option<PullRequest>> {
        let query = format!("pullrequests?searchCriteria.status=all&searchCriteria.sourceRefName=refs/heads/{}&$top=5", super::gitlab::encode(branch));
        Box::pin(async move {
            let v = self.api.get(&self.git(&query)).await?;
            let mut prs: Vec<PullRequest> = arr(&v, "value").iter().map(|p| self.parse_pr(p)).collect();
            prs.sort_by_key(|p| (!p.state.is_open(), std::cmp::Reverse(p.updated_ms)));
            Ok(prs.into_iter().next())
        })
    }

    fn pull_request(&self, number: u64) -> BoxFuture<'_, PullRequestDetail> {
        Box::pin(async move {
            let pr = self.api.get(&self.git(&format!("pullrequests/{number}")));
            let threads = self.api.get(&self.git(&format!("pullRequests/{number}/threads")));
            let statuses = self.api.get(&self.git(&format!("pullRequests/{number}/statuses")));
            let commits = self.api.get(&self.git(&format!("pullRequests/{number}/commits")));
            let (pr, threads, statuses, commits) = tokio::join!(pr, threads, statuses, commits);
            let v = pr?;
            let pr = self.parse_pr(&v);
            let mut detail = PullRequestDetail {
                body: s(&v, "description"),
                head_sha: s(&v, "lastMergeSourceCommit/commitId"),
                mergeable: pr.mergeable,
                merge_methods: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
                auto_merge: json::at(&v, "autoCompleteSetBy").map(|_| MergeMethod::Squash),
                reviews: arr(&v, "reviewers")
                    .iter()
                    .filter_map(|r| {
                        let vote = json::at(r, "vote").and_then(|x| x.as_i64()).unwrap_or(0);
                        let state = match vote {
                            10 | 5 => ReviewState::Approved,
                            -10 | -5 => ReviewState::ChangesRequested,
                            _ => return None,
                        };
                        Some(Review { author: s(r, "displayName"), state, body: String::new(), submitted_ms: 0 })
                    })
                    .collect(),
                pr,
                ..Default::default()
            };
            if let Ok(threads) = threads {
                for t in arr(&threads, "value").iter().filter(|t| !b(t, "isDeleted")) {
                    let comments: Vec<Comment> = arr(t, "comments")
                        .iter()
                        .filter(|c| s(c, "commentType") != "system" && !b(c, "isDeleted"))
                        .map(|c| Comment {
                            author: s(c, "author/displayName"),
                            body: s(c, "content"),
                            created_ms: time(c, "publishedDate"),
                            id: format!("{}/{}", u(t, "id"), u(c, "id")),
                            ..Default::default()
                        })
                        .collect();
                    if comments.is_empty() {
                        continue;
                    }
                    let path = s(t, "threadContext/filePath").trim_start_matches('/').to_owned();
                    if path.is_empty() {
                        detail.comments.extend(comments);
                    } else {
                        detail.threads.push(ReviewThread {
                            id: u(t, "id").to_string(),
                            line: u(t, "threadContext/rightFileStart/line") as u32,
                            path,
                            old_side: false,
                            resolved: matches!(s(t, "status").as_str(), "fixed" | "closed" | "wontFix" | "byDesign"),
                            outdated: false,
                            comments,
                        });
                    }
                }
                detail.comments.sort_by_key(|c| c.created_ms);
            }
            if let Ok(statuses) = statuses {
                detail.checks = arr(&statuses, "value")
                    .iter()
                    .map(|c| Check {
                        name: s(c, "context/name"),
                        group: s(c, "context/genre"),
                        state: match s(c, "state").as_str() {
                            "succeeded" => CheckState::Passed,
                            "failed" | "error" => CheckState::Failed,
                            "pending" => CheckState::Running,
                            "notApplicable" => CheckState::Skipped,
                            _ => CheckState::Queued,
                        },
                        started_ms: time(c, "creationDate"),
                        finished_ms: time(c, "updatedDate"),
                        url: s(c, "targetUrl"),
                        ..Default::default()
                    })
                    .collect();
                for c in &detail.checks {
                    detail.pr.checks.add(c.state);
                }
            }
            if let Ok(commits) = commits {
                detail.commits = arr(&commits, "value")
                    .iter()
                    .rev()
                    .map(|c| PrCommit {
                        sha: s(c, "commitId"),
                        title: s(c, "comment").lines().next().unwrap_or_default().to_owned(),
                        author: s(c, "author/name"),
                        committed_ms: time(c, "author/date"),
                    })
                    .collect();
            }
            Ok(detail)
        })
    }

    fn merge(&self, req: MergeRequest) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let strategy = match req.method {
                MergeMethod::Merge => "noFastForward",
                MergeMethod::Squash => "squash",
                MergeMethod::Rebase => "rebase",
            };
            let options = format!(r#""completionOptions":{{"mergeStrategy":"{strategy}","deleteSourceBranch":{}}}"#, req.delete_branch);
            let body = if req.auto {
                let me = self.me().await?.0;
                format!(r#"{{"autoCompleteSetBy":{{"id":{}}},{options}}}"#, quote(&me))
            } else {
                let head = if req.head_sha.is_empty() {
                    s(&self.api.get(&self.git(&format!("pullrequests/{}", req.number))).await?, "lastMergeSourceCommit/commitId")
                } else {
                    req.head_sha.clone()
                };
                format!(r#"{{"status":"completed","lastMergeSourceCommit":{{"commitId":{}}},{options}}}"#, quote(&head))
            };
            self.api.json("PATCH", &self.git(&format!("pullrequests/{}", req.number)), Some(body)).await.map(drop)
        })
    }

    fn disable_auto_merge(&self, number: u64) -> BoxFuture<'_, ()> {
        let body = format!(r#"{{"autoCompleteSetBy":{{"id":"{NO_ONE}"}}}}"#);
        Box::pin(async move { self.api.json("PATCH", &self.git(&format!("pullrequests/{number}")), Some(body)).await.map(drop) })
    }

    fn failed_log(&self, _: &Check) -> BoxFuture<'_, String> {
        Box::pin(async { Ok(String::new()) })
    }

    fn pr_ref(&self, number: u64) -> String {
        format!("refs/pull/{number}/merge")
    }

    fn diff(&self, _: u64) -> BoxFuture<'_, String> {
        // Read from the merge ref in the local clone (see `Forge::pull_request_diff`).
        super::unsupported(ForgeKind::AzureDevOps)
    }

    fn submit_review(&self, number: u64, review: ReviewSubmission) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            for c in &review.comments {
                self.thread_comment(number, &c.body, Some((&c.path, c.line))).await?;
            }
            if !review.body.trim().is_empty() {
                self.thread_comment(number, &review.body, None).await?;
            }
            let vote = match review.event {
                ReviewEvent::Approve => 10,
                ReviewEvent::RequestChanges => -5,
                ReviewEvent::Comment => return Ok(()),
            };
            let me = self.me().await?.0;
            let body = format!(r#"{{"vote":{vote}}}"#);
            self.api.json("PUT", &self.git(&format!("pullRequests/{number}/reviewers/{me}")), Some(body)).await.map(drop)
        })
    }

    fn job_log(&self, _: &Check) -> BoxFuture<'_, String> {
        super::unsupported(ForgeKind::AzureDevOps)
    }

    fn rerun(&self, _: Vec<Check>, _: bool) -> BoxFuture<'_, ()> {
        super::unsupported(ForgeKind::AzureDevOps)
    }

    fn update(&self, number: u64, action: PrAction, _head: String) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let body = match action {
                PrAction::Close => r#"{"status":"abandoned"}"#,
                PrAction::Reopen => r#"{"status":"active"}"#,
                PrAction::MarkDraft => r#"{"isDraft":true}"#,
                PrAction::MarkReady => r#"{"isDraft":false}"#,
                PrAction::DeleteBranch | PrAction::UpdateBranch | PrAction::RebaseBranch => {
                    return Err(ForgeError::NotConfigured("Azure DevOps does this from the pull request’s page.".into()));
                }
            };
            self.api.json("PATCH", &self.git(&format!("pullrequests/{number}")), Some(body.into())).await.map(drop)
        })
    }

    fn edit(&self, number: u64, edit: PrEdit) -> BoxFuture<'_, Option<String>> {
        Box::pin(async move {
            match edit {
                PrEdit::Describe { title, body } => {
                    let body = format!(r#"{{"title":{},"description":{}}}"#, quote(title.trim()), quote(&body));
                    self.api.json("PATCH", &self.git(&format!("pullrequests/{number}")), Some(body)).await.map(|_| None)
                }
                PrEdit::Comment { body } => self.thread_comment(number, &body, None).await.map(|_| None),
                PrEdit::Reply { thread, body } => {
                    let payload = format!(r#"{{"content":{},"parentCommentId":1,"commentType":1}}"#, quote(&body));
                    self.api.json("POST", &self.git(&format!("pullRequests/{number}/threads/{thread}/comments")), Some(payload)).await.map(|_| None)
                }
                PrEdit::Resolve { thread, resolved } => {
                    let payload = format!(r#"{{"status":"{}"}}"#, if resolved { "fixed" } else { "active" });
                    self.api.json("PATCH", &self.git(&format!("pullRequests/{number}/threads/{thread}")), Some(payload)).await.map(|_| None)
                }
                PrEdit::EditComment { id, body } => {
                    let (thread, comment) = id.split_once('/').ok_or_else(|| ForgeError::NotFound("No such comment.".into()))?;
                    let payload = format!(r#"{{"content":{}}}"#, quote(&body));
                    let path = self.git(&format!("pullRequests/{number}/threads/{thread}/comments/{comment}"));
                    self.api.json("PATCH", &path, Some(payload)).await.map(|_| None)
                }
                PrEdit::Labels { add, remove } => {
                    for name in add {
                        let payload = format!(r#"{{"name":{}}}"#, quote(name.trim()));
                        self.api.json("POST", &self.git(&format!("pullRequests/{number}/labels")), Some(payload)).await?;
                    }
                    for name in remove {
                        let path = self.git(&format!("pullRequests/{number}/labels/{}", super::gitlab::encode(name.trim())));
                        self.api.json("DELETE", &path, None).await?;
                    }
                    Ok(None)
                }
                _ => Err(ForgeError::Unsupported(ForgeKind::AzureDevOps)),
            }
        })
    }

    fn retarget(&self, number: u64, base: &str) -> BoxFuture<'_, ()> {
        let body = format!(r#"{{"targetRefName":{}}}"#, quote(&format!("refs/heads/{base}")));
        Box::pin(async move { self.api.json("PATCH", &self.git(&format!("pullrequests/{number}")), Some(body)).await.map(drop) })
    }

    fn open(&self, request: OpenRequest) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let base = if request.base.is_empty() {
                let repo = self.api.get(&self.git("")).await?;
                s(&repo, "defaultBranch")
            } else {
                format!("refs/heads/{}", request.base)
            };
            let body = format!(
                r#"{{"sourceRefName":{},"targetRefName":{},"title":{},"description":{},"isDraft":{}}}"#,
                quote(&format!("refs/heads/{}", request.head)),
                quote(&base),
                quote(request.title.trim()),
                quote(&request.body),
                request.draft
            );
            let v = self.api.json("POST", &self.git("pullrequests"), Some(body)).await?;
            Ok(self.web(u(&v, "pullRequestId")))
        })
    }
}

impl IssueTracker for Azure {
    fn kind(&self) -> TrackerKind {
        TrackerKind::AzureDevOps
    }

    fn issues(&self, query: &IssueQuery) -> BoxFuture<'_, Vec<Issue>> {
        let query = query.clone();
        Box::pin(async move {
            let mut conds = vec!["[System.TeamProject] = @project".to_owned()];
            match query.state {
                IssueStateFilter::Open => conds.push("[System.StateCategory] NOT IN ('Completed', 'Removed')".into()),
                IssueStateFilter::Closed => conds.push("[System.StateCategory] IN ('Completed', 'Removed')".into()),
                IssueStateFilter::All => {}
            }
            let wiql_text = |t: &str| t.replace('\'', "''");
            match query.assignee.as_str() {
                "" if query.text.is_empty() && query.labels.is_empty() && query.state == IssueStateFilter::Open => {
                    conds.push("[System.AssignedTo] = @Me".into())
                }
                "" => {}
                "@me" => conds.push("[System.AssignedTo] = @Me".into()),
                name => conds.push(format!("[System.AssignedTo] = '{}'", wiql_text(name))),
            }
            if !query.text.is_empty() {
                match query.text.trim_start_matches('#').parse::<u64>() {
                    Ok(id) => conds.push(format!("[System.Id] = {id}")),
                    Err(_) => conds.push(format!("[System.Title] CONTAINS '{}'", wiql_text(&query.text))),
                }
            }
            for label in &query.labels {
                conds.push(format!("[System.Tags] CONTAINS '{}'", wiql_text(label)));
            }
            let wiql = format!("SELECT [System.Id] FROM WorkItems WHERE {} ORDER BY [System.ChangedDate] DESC", conds.join(" AND "));
            let limit = super::limit_or_page(query.limit).min(200);
            let v = self.api.json("POST", &self.wit(&format!("wiql?$top={limit}")), Some(format!(r#"{{"query":{}}}"#, quote(&wiql)))).await?;
            let ids: Vec<String> = arr(&v, "workItems").iter().map(|w| u(w, "id").to_string()).collect();
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            let items = self.api.get(&self.wit(&format!("workitems?ids={}", ids.join(",")))).await?;
            Ok(arr(&items, "value").iter().map(|w| parse_work_item(w, &self.org, &self.project)).collect())
        })
    }

    fn issue(&self, key: &str) -> BoxFuture<'_, IssueDetail> {
        let id = key.trim_start_matches('#').to_owned();
        Box::pin(async move {
            let item = self.api.get(&self.wit(&format!("workitems/{id}?$expand=relations")));
            let comments = self.api.get(&self.wit(&format!("workItems/{id}/comments")));
            let updates = self.api.get(&self.wit(&format!("workItems/{id}/updates")));
            let (item, comments, updates) = tokio::join!(item, comments, updates);
            let item = item?;
            let issue = parse_work_item(&item, &self.org, &self.project);
            let kind = s(&item, "fields/System.WorkItemType");
            let transitions =
                self.work_item_states(&kind).await.into_iter().map(|(name, _)| name).filter(|n| *n != issue.status).collect();
            let comments = comments
                .map(|c| {
                    arr(&c, "comments")
                        .iter()
                        .map(|c| Comment {
                            author: s(c, "createdBy/displayName"),
                            body: html_text(&s(c, "text")),
                            created_ms: time(c, "createdDate"),
                            id: u(c, "id").to_string(),
                            editable: true,
                            ..Default::default()
                        })
                        .rev()
                        .collect()
                })
                .unwrap_or_default();
            let mut events = Vec::new();
            if let Ok(updates) = updates {
                for up in arr(&updates, "value") {
                    let actor = s(up, "revisedBy/displayName");
                    let at_ms = time(up, "fields/System.ChangedDate/newValue");
                    let mut push = |kind, subject: String| events.push(IssueEvent { kind, actor: actor.clone(), subject, at_ms });
                    if let Some(state) = json::opt_s(up, "fields/System.State/newValue").filter(|_| json::at(up, "fields/System.State/oldValue").is_some()) {
                        push(IssueEventKind::Moved, state);
                    }
                    if json::at(up, "fields/System.AssignedTo").is_some() {
                        match json::opt_s(up, "fields/System.AssignedTo/newValue/displayName") {
                            Some(who) => push(IssueEventKind::Assigned, who),
                            None => push(IssueEventKind::Unassigned, s(up, "fields/System.AssignedTo/oldValue/displayName")),
                        }
                    }
                    if let Some(title) = json::opt_s(up, "fields/System.Title/newValue").filter(|_| json::at(up, "fields/System.Title/oldValue").is_some()) {
                        push(IssueEventKind::Renamed, title);
                    }
                }
            }
            let linked = arr(&item, "relations")
                .iter()
                .filter(|r| s(r, "attributes/name") == "Pull Request")
                .map(|r| {
                    let number = s(r, "url").rsplit("%2F").next().and_then(|n| n.parse().ok()).unwrap_or(0);
                    LinkedPullRequest { number, title: format!("!{number}"), url: s(r, "url"), ..Default::default() }
                })
                .collect();
            Ok(IssueDetail {
                body: html_text(&s(&item, "fields/System.Description")),
                comments,
                events,
                linked,
                assignees: issue.assignee.iter().cloned().collect(),
                transitions,
                issue,
                ..Default::default()
            })
        })
    }

    fn edit(&self, key: &str, edit: IssueEdit) -> BoxFuture<'_, ()> {
        let id = key.trim_start_matches('#').to_owned();
        Box::pin(async move {
            match edit {
                IssueEdit::Comment { body } | IssueEdit::InternalNote { body } => {
                    let payload = format!(r#"{{"text":{}}}"#, quote(&body));
                    self.api.json("POST", &self.wit(&format!("workItems/{id}/comments")), Some(payload)).await.map(drop)
                }
                IssueEdit::EditComment { id: comment, body } => {
                    let payload = format!(r#"{{"text":{}}}"#, quote(&body));
                    self.api.json("PATCH", &self.wit(&format!("workItems/{id}/comments/{comment}")), Some(payload)).await.map(drop)
                }
                IssueEdit::Describe { title, body } => self
                    .patch_work_item(&id, &[("/fields/System.Title", quote(title.trim())), ("/fields/System.Description", quote(&body))])
                    .await
                    .map(drop),
                IssueEdit::Transition { to } => self.patch_work_item(&id, &[("/fields/System.State", quote(to.trim()))]).await.map(drop),
                IssueEdit::Close | IssueEdit::Reopen => {
                    let item = self.api.get(&self.wit(&format!("workitems/{id}"))).await?;
                    let states = self.work_item_states(&s(&item, "fields/System.WorkItemType")).await;
                    let want = if matches!(edit, IssueEdit::Close) { "Completed" } else { "Proposed" };
                    let state = states.iter().find(|(_, c)| c == want).map(|(n, _)| n.clone());
                    let state = state.ok_or_else(|| ForgeError::NotConfigured("The work item’s process has no such state.".into()))?;
                    self.patch_work_item(&id, &[("/fields/System.State", quote(&state))]).await.map(drop)
                }
                IssueEdit::Labels { add, remove } => {
                    let item = self.api.get(&self.wit(&format!("workitems/{id}"))).await?;
                    let mut tags: Vec<String> =
                        s(&item, "fields/System.Tags").split(';').map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect();
                    for t in add {
                        if !tags.iter().any(|x| x.eq_ignore_ascii_case(t.trim())) {
                            tags.push(t.trim().to_owned());
                        }
                    }
                    tags.retain(|t| !remove.iter().any(|r| r.trim().eq_ignore_ascii_case(t)));
                    self.patch_work_item(&id, &[("/fields/System.Tags", quote(&tags.join("; ")))]).await.map(drop)
                }
                IssueEdit::Assignees { add, remove } => {
                    let who = match add.first() {
                        Some(name) if name.trim() == "@me" => quote(&self.me().await?.1),
                        Some(name) => quote(name.trim()),
                        None if !remove.is_empty() => quote(""),
                        None => return Ok(()),
                    };
                    self.patch_work_item(&id, &[("/fields/System.AssignedTo", who)]).await.map(drop)
                }
                IssueEdit::React { .. } | IssueEdit::ReactComment { .. } => {
                    Err(ForgeError::NotConfigured("Azure Boards has no reactions.".into()))
                }
            }
        })
    }

    fn create(&self, issue: NewIssue) -> BoxFuture<'_, (String, String)> {
        Box::pin(async move {
            let mut ops = vec![("/fields/System.Title", quote(&issue.title)), ("/fields/System.Description", quote(&issue.body))];
            if !issue.labels.is_empty() {
                ops.push(("/fields/System.Tags", quote(&issue.labels.join("; "))));
            }
            if let Some(name) = issue.assignees.first() {
                let who = if name.trim() == "@me" { self.me().await?.1 } else { name.trim().to_owned() };
                ops.push(("/fields/System.AssignedTo", quote(&who)));
            }
            let body: Vec<String> = ops.iter().map(|(path, value)| format!(r#"{{"op":"add","path":"{path}","value":{value}}}"#)).collect();
            let kind = if issue.team.is_empty() { "Task".to_owned() } else { issue.team.clone() };
            let path = self.wit(&format!("workitems/${}", super::gitlab::encode(&kind)));
            let response = self.api.raw("POST", &path, Some(format!("[{}]", body.join(","))), "application/json-patch+json", "application/json").await?;
            let v = json::parse(&response.body, "work item")?;
            let id = u(&v, "id");
            Ok((format!("#{id}"), format!("https://dev.azure.com/{}/{}/_workitems/edit/{id}", self.org, self.project)))
        })
    }
}

fn parse_work_item(w: &Value, org: &str, project: &str) -> Issue {
    let id = u(w, "id");
    let state = s(w, "fields/System.State");
    let done = matches!(state.as_str(), "Closed" | "Done" | "Removed" | "Resolved" | "Completed");
    Issue {
        tracker: TrackerKind::AzureDevOps,
        key: format!("#{id}"),
        title: s(w, "fields/System.Title"),
        state: if done { IssueState::Closed } else if matches!(state.as_str(), "Active" | "Doing" | "In Progress" | "Committed") { IssueState::Started } else { IssueState::Open },
        status: state,
        author: s(w, "fields/System.CreatedBy/displayName"),
        assignee: json::opt_s(w, "fields/System.AssignedTo/displayName"),
        labels: s(w, "fields/System.Tags").split(';').map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect(),
        url: format!("https://dev.azure.com/{org}/{project}/_workitems/edit/{id}"),
        updated_ms: time(w, "fields/System.ChangedDate"),
        comments: u(w, "fields/System.CommentCount") as u32,
        branch: None,
    }
}

/// Azure stores descriptions and comments as HTML; this keeps the text.
pub(crate) fn html_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    let mut tag = String::new();
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let name = tag.trim_start_matches('/').split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
                if matches!(name.as_str(), "br" | "br/" | "p" | "div" | "li") && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            _ if in_tag => tag.push(c),
            _ => out.push(c),
        }
    }
    out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_text() {
        assert_eq!(html_text("<div>Crash on <b>save</b></div><div>Steps&nbsp;below</div>"), "Crash on save\nSteps below");
    }
}
