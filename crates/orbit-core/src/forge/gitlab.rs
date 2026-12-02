//! GitLab through the user's own `glab`, using `glab api` so Orbit reads
//! GitLab's documented REST JSON rather than CLI table output.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use orbit_proto::*;
use sonic_rs::{JsonValueTrait as _, Value};
use tokio::sync::Semaphore;

use super::cli::{self, Call, Output};
use super::json::{self, arr, b, s, time, u};
use super::{BoxFuture, ForgeError, ForgeHost, IssueTracker, MergeRequest, ReviewSubmission};

const TIMEOUT: Duration = Duration::from_secs(45);
/// The messages GitLab would write for a merge, and the head they are for.
const MERGE_MESSAGES_QUERY: &str = "query($fullPath: ID!, $iid: String!) { project(fullPath: $fullPath) { \
mergeRequest(iid: $iid) { title diffHeadSha squashOnMerge defaultMergeCommitMessage defaultSquashCommitMessage } } }";

pub(crate) struct GitLab {
    pub glab: PathBuf,
    pub repo: ForgeRepo,
    pub root: PathBuf,
    pub permits: Arc<Semaphore>,
    /// `GITLAB_TOKEN` when a token is saved in Settings.
    pub env: Vec<(String, String)>,
}

impl GitLab {
    /// `projects/<url-encoded path>`.
    fn project(&self) -> String {
        format!("projects/{}", encode(&self.repo.path))
    }

    async fn api(&self, method: &str, endpoint: &str, fields: &[(&str, String)]) -> Result<Output, ForgeError> {
        let mut args = vec!["api".to_owned(), "--hostname".into(), self.repo.host.clone()];
        if method != "GET" {
            args.extend(["-X".into(), method.into()]);
        }
        for (key, value) in fields {
            args.extend(["-f".into(), format!("{key}={value}")]);
        }
        args.push(endpoint.to_owned());
        let call = Call { name: "glab", program: &self.glab, cwd: &self.root, args, stdin: None, timeout: TIMEOUT, env: &self.env };
        let out = cli::run(&self.permits, call).await?;
        if out.ok() { Ok(out) } else { Err(classify(&out.message(), &self.repo.host)) }
    }

    async fn get(&self, endpoint: &str, what: &str) -> Result<Value, ForgeError> {
        let out = self.api("GET", endpoint, &[]).await?;
        json::parse(&out.stdout, what)
    }
}

impl ForgeHost for GitLab {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitLab
    }

    fn auth(&self) -> BoxFuture<'_, ForgeAuth> {
        Box::pin(async move {
            let call = Call {
                name: "glab",
                program: &self.glab,
                cwd: &self.root,
                args: vec!["auth".into(), "status".into(), "--hostname".into(), self.repo.host.clone()],
                stdin: None,
                timeout: Duration::from_secs(20),
                env: &self.env,
            };
            let out = cli::run(&self.permits, call).await?;
            Ok(parse_auth(&format!("{}\n{}", out.stdout_text(), out.stderr), &self.repo.host))
        })
    }

    fn pull_requests(&self, filter: PrFilter, limit: u32) -> BoxFuture<'_, Vec<PullRequest>> {
        Box::pin(async move {
            let scope = match filter {
                PrFilter::Open => "state=opened".to_owned(),
                PrFilter::Mine | PrFilter::Assigned => "state=opened&scope=assigned_to_me".to_owned(),
                PrFilter::ReviewRequested => {
                    // GitLab filters by reviewer name, so ask who "me" is.
                    let me = s(&self.get("user", "account").await?, "username");
                    format!("state=opened&scope=all&reviewer_username={}", encode(&me))
                }
                PrFilter::Authored => "state=opened&scope=created_by_me".to_owned(),
                PrFilter::Merged => "state=merged".to_owned(),
                PrFilter::Closed => "state=closed".to_owned(),
            };
            // GitLab pages at 100.
            let mut prs = Vec::new();
            let mut page = 1;
            while (prs.len() as u32) < limit {
                let per_page = (limit - prs.len() as u32).min(100);
                let endpoint = format!("{}/merge_requests?{scope}&per_page={per_page}&page={page}&order_by=updated_at", self.project());
                let v = self.get(&endpoint, "merge requests").await?;
                let batch: Vec<PullRequest> = json::items(&v).iter().map(parse_mr).collect();
                let done = (batch.len() as u32) < per_page;
                prs.extend(batch);
                if done {
                    break;
                }
                page += 1;
            }
            Ok(prs)
        })
    }

    fn pull_request_for_branch(&self, branch: &str) -> BoxFuture<'_, Option<PullRequest>> {
        let endpoint = format!("{}/merge_requests?source_branch={}&per_page=5&order_by=updated_at", self.project(), encode(branch));
        Box::pin(async move {
            let v = self.get(&endpoint, "merge requests").await?;
            let mut mrs: Vec<PullRequest> = json::items(&v).iter().map(parse_mr).filter(|p| !p.cross_repo).collect();
            mrs.sort_by_key(|p| (!p.state.is_open(), std::cmp::Reverse(p.updated_ms)));
            Ok(mrs.into_iter().next())
        })
    }

    fn pull_request(&self, number: u64) -> BoxFuture<'_, PullRequestDetail> {
        Box::pin(async move {
            let base = format!("{}/merge_requests/{number}", self.project());
            let notes = format!("{base}/notes?sort=asc&order_by=created_at&per_page=100");
            let approvals = format!("{base}/approvals");
            let (mr, notes, approvals) = tokio::join!(
                self.get(&base, "merge request"),
                self.get(&notes, "comments"),
                self.get(&approvals, "approvals")
            );
            let mr = mr?;
            let pipeline = u(&mr, "head_pipeline/id");
            let jobs = if pipeline > 0 {
                let endpoint = format!("{}/pipelines/{pipeline}/jobs?per_page=100", self.project());
                self.get(&endpoint, "pipeline jobs").await.ok()
            } else {
                None
            };
            Ok(parse_mr_detail(&mr, notes.ok().as_ref(), approvals.ok().as_ref(), jobs.as_ref()))
        })
    }

    fn merge(&self, req: MergeRequest) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let base = format!("{}/merge_requests/{}", self.project(), req.number);
            let mut fields = vec![
                ("squash", (req.method == MergeMethod::Squash).to_string()),
                ("should_remove_source_branch", req.delete_branch.to_string()),
            ];
            let mut head_sha = req.head_sha.clone();
            if req.remove_credits {
                let query = [
                    ("query", MERGE_MESSAGES_QUERY.to_owned()),
                    ("fullPath", self.repo.path.clone()),
                    ("iid", req.number.to_string()),
                ];
                let v = json::parse(&self.api("POST", "graphql", &query).await?.stdout, "merge messages")?;
                let Some(proposed) = json::at(&v, "data/project/mergeRequest") else {
                    return Err(ForgeError::Failed(
                        "GitLab didn't say what the merge message would be, so the merge was not started.".into(),
                    ));
                };
                let cleaned = cleaned_merge_messages(proposed, req.method == MergeMethod::Squash);
                if !cleaned.is_empty() && head_sha.is_empty() {
                    // Merge only the head these messages were read for.
                    head_sha = s(proposed, "diffHeadSha");
                }
                fields.extend(cleaned);
            }
            if !head_sha.is_empty() {
                fields.push(("sha", head_sha));
            }
            if req.auto {
                // `auto_merge` on GitLab 17+, the older name before it.
                fields.push(("auto_merge", "true".into()));
                fields.push(("merge_when_pipeline_succeeds", "true".into()));
            }
            self.api("PUT", &format!("{base}/merge"), &fields).await.map(|_| ())
        })
    }

    fn disable_auto_merge(&self, number: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let endpoint = format!("{}/merge_requests/{number}/cancel_merge_when_pipeline_succeeds", self.project());
            self.api("POST", &endpoint, &[]).await.map(|_| ())
        })
    }

    fn failed_log(&self, check: &Check) -> BoxFuture<'_, String> {
        let job = check.job.clone();
        Box::pin(async move {
            if job.is_empty() {
                return Ok(String::new());
            }
            let out = self.api("GET", &format!("{}/jobs/{job}/trace", self.project()), &[]).await?;
            Ok(clean_trace(&out.stdout_text()))
        })
    }

    fn pr_ref(&self, number: u64) -> String {
        format!("refs/merge-requests/{number}/head")
    }

    fn diff(&self, number: u64) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let endpoint = format!("{}/merge_requests/{number}/diffs?per_page=100", self.project());
            let v = self.get(&endpoint, "merge request diff").await?;
            Ok(patch_from_diffs(&v))
        })
    }

    fn submit_review(&self, number: u64, review: ReviewSubmission) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let base = format!("{}/merge_requests/{number}", self.project());
            // Line comments need diff positions glab can't send as fields;
            // they go in one note that names each line.
            let note = review_note(&review);
            if !note.trim().is_empty() {
                self.api("POST", &format!("{base}/notes"), &[("body", note)]).await?;
            }
            if review.event == ReviewEvent::Approve {
                let mut fields = Vec::new();
                if !review.head_sha.is_empty() {
                    fields.push(("sha", review.head_sha.clone()));
                }
                self.api("POST", &format!("{base}/approve"), &fields).await?;
            }
            Ok(())
        })
    }

    fn job_log(&self, check: &Check) -> BoxFuture<'_, String> {
        let job = check.job.clone();
        Box::pin(async move {
            let out = self.api("GET", &format!("{}/jobs/{job}/trace", self.project()), &[]).await?;
            Ok(clean_trace(&out.stdout_text()))
        })
    }

    fn rerun(&self, checks: Vec<Check>, _failed_only: bool) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            for check in checks {
                self.api("POST", &format!("{}/jobs/{}/retry", self.project(), check.job), &[]).await?;
            }
            Ok(())
        })
    }

    fn edit(&self, number: u64, edit: PrEdit) -> BoxFuture<'_, Option<String>> {
        Box::pin(async move {
            let base = format!("{}/merge_requests/{number}", self.project());
            match edit {
                PrEdit::Describe { title, body } => {
                    self.api("PUT", &base, &[("title", title.trim().to_owned()), ("description", body)]).await.map(|_| None)
                }
                PrEdit::Comment { body } => self.api("POST", &format!("{base}/notes"), &[("body", body)]).await.map(|_| None),
                PrEdit::Labels { add, remove } => self.api("PUT", &base, &label_fields(&add, &remove)).await.map(|_| None),
                PrEdit::RequestReviewers { reviewers } => {
                    let current = self.get(&base, "merge request").await?;
                    let mut ids: Vec<u64> = arr(&current, "reviewers").iter().map(|r| u(r, "id")).collect();
                    for name in reviewers.iter().map(|r| r.trim().trim_start_matches('@')).filter(|r| !r.is_empty()) {
                        let id = self.user_id(name).await?;
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                    self.api("PUT", &base, &id_fields("reviewer_ids", &ids)).await.map(|_| None)
                }
                PrEdit::React { reaction } => {
                    self.api("POST", &format!("{base}/award_emoji"), &[("name", reaction.gitlab().to_owned())]).await.map(|_| None)
                }
                PrEdit::Revert => Err(ForgeError::NotConfigured(
                    "GitLab reverts a merge request from its page: open it and choose Revert.".into(),
                )),
                PrEdit::EditComment { id, body } => {
                    self.api("PUT", &format!("{base}/notes/{id}"), &[("body", body)]).await.map(|_| None)
                }
                PrEdit::ReactComment { id, reaction } => self
                    .api("POST", &format!("{base}/notes/{id}/award_emoji"), &[("name", reaction.gitlab().to_owned())])
                    .await
                    .map(|_| None),
                PrEdit::Reply { thread, body } => {
                    self.api("POST", &format!("{base}/discussions/{thread}/notes"), &[("body", body)]).await.map(|_| None)
                }
                PrEdit::Resolve { thread, resolved } => self
                    .api("PUT", &format!("{base}/discussions/{thread}"), &[("resolved", resolved.to_string())])
                    .await
                    .map(|_| None),
                PrEdit::MaintainerEdits { allow } => {
                    self.api("PUT", &base, &[("allow_collaboration", allow.to_string())]).await.map(|_| None)
                }
            }
        })
    }

    fn update(&self, number: u64, action: PrAction, head: String) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let base = format!("{}/merge_requests/{number}", self.project());
            match action {
                PrAction::Close => self.api("PUT", &base, &[("state_event", "close".into())]).await.map(drop),
                PrAction::Reopen => self.api("PUT", &base, &[("state_event", "reopen".into())]).await.map(drop),
                PrAction::UpdateBranch | PrAction::RebaseBranch => self.api("PUT", &format!("{base}/rebase"), &[]).await.map(drop),
                PrAction::MarkReady | PrAction::MarkDraft => {
                    let title = s(&self.get(&base, "merge request").await?, "title");
                    let title = draft_title(&title, action == PrAction::MarkDraft);
                    self.api("PUT", &base, &[("title", title)]).await.map(drop)
                }
                PrAction::DeleteBranch => {
                    let endpoint = format!("{}/repository/branches/{}", self.project(), encode(&head));
                    match self.api("DELETE", &endpoint, &[]).await {
                        Err(ForgeError::NotFound(_)) => Ok(()),
                        other => other.map(drop),
                    }
                }
            }
        })
    }
}

impl GitLab {
    /// The numeric id of the user called `username`.
    async fn user_id(&self, username: &str) -> Result<u64, ForgeError> {
        let v = self.get(&format!("users?username={}", encode(username)), "user").await?;
        json::items(&v).first().map(|u0| u(u0, "id")).filter(|id| *id > 0).ok_or_else(|| ForgeError::NotFound(format!("No GitLab user called {username}.")))
    }
}

/// `add_labels` and `remove_labels` fields, comma-separated.
fn label_fields(add: &[String], remove: &[String]) -> Vec<(&'static str, String)> {
    let list = |items: &[String]| items.iter().map(|i| i.trim()).filter(|i| !i.is_empty()).collect::<Vec<_>>().join(",");
    let mut fields = Vec::new();
    if !list(add).is_empty() {
        fields.push(("add_labels", list(add)));
    }
    if !list(remove).is_empty() {
        fields.push(("remove_labels", list(remove)));
    }
    fields
}

/// An id list field (`assignee_ids[]=1`…); `0` clears it.
fn id_fields(name: &'static str, ids: &[u64]) -> Vec<(&'static str, String)> {
    if ids.is_empty() {
        return vec![(name, "0".into())];
    }
    let key: &'static str = match name {
        "reviewer_ids" => "reviewer_ids[]",
        _ => "assignee_ids[]",
    };
    ids.iter().map(|id| (key, id.to_string())).collect()
}

/// The merge API's message fields for the proposed messages without their
/// agent credits; only those that change. A message left empty becomes the
/// title, since GitLab would put its default (credits and all) back.
fn cleaned_merge_messages(proposed: &Value, squash: bool) -> Vec<(&'static str, String)> {
    let title = s(proposed, "title");
    let clean = |path: &str| {
        let message = json::opt_s(proposed, path)?;
        let cleaned = super::credits::remove_agent_credits(&message);
        let cleaned = if cleaned.trim().is_empty() && !title.is_empty() { title.clone() } else { cleaned };
        (cleaned != message).then_some(cleaned)
    };
    let mut fields = Vec::new();
    if let Some(merge) = clean("defaultMergeCommitMessage") {
        fields.push(("merge_commit_message", merge));
    }
    // A project that always squashes uses the squash message either way.
    if (squash || b(proposed, "squashOnMerge"))
        && let Some(message) = clean("defaultSquashCommitMessage")
    {
        fields.push(("squash_commit_message", message));
    }
    fields
}

/// A merge request title marked as a draft, or not.
pub(crate) fn draft_title(title: &str, draft: bool) -> String {
    let mut bare = title.trim();
    for prefix in ["Draft:", "[Draft]", "(Draft)", "WIP:", "[WIP]"] {
        if bare.len() >= prefix.len() && bare[..prefix.len()].eq_ignore_ascii_case(prefix) {
            bare = bare[prefix.len()..].trim_start();
        }
    }
    if draft { format!("Draft: {bare}") } else { bare.to_owned() }
}

/// The note a review becomes on GitLab: the summary, then each line
/// comment under its file and line.
pub(crate) fn review_note(review: &ReviewSubmission) -> String {
    let mut out = review.body.trim().to_owned();
    for c in &review.comments {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        let lines = match c.start_line.filter(|s| *s < c.line) {
            Some(start) => format!("{start}-{}", c.line),
            None => c.line.to_string(),
        };
        out.push_str(&format!("**`{}:{lines}`**\n\n{}", c.path, c.body.trim()));
    }
    out
}

/// A git patch from GitLab's per-file diffs (which leave out the headers).
pub(crate) fn patch_from_diffs(v: &Value) -> String {
    let mut out = String::new();
    for d in json::items(v) {
        let (old, new) = (s(d, "old_path"), s(d, "new_path"));
        out.push_str(&format!("diff --git a/{old} b/{new}\n"));
        if b(d, "new_file") {
            out.push_str("new file mode 100644\n--- /dev/null\n");
        } else {
            if b(d, "renamed_file") {
                out.push_str(&format!("rename from {old}\nrename to {new}\n"));
            }
            out.push_str(&format!("--- a/{old}\n"));
        }
        if b(d, "deleted_file") {
            out.push_str("+++ /dev/null\n");
        } else {
            out.push_str(&format!("+++ b/{new}\n"));
        }
        let body = s(d, "diff");
        out.push_str(&body);
        if !body.is_empty() && !body.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

impl IssueTracker for GitLab {
    fn kind(&self) -> TrackerKind {
        TrackerKind::GitLab
    }

    fn issues(&self, query: &IssueQuery) -> BoxFuture<'_, Vec<Issue>> {
        let query = query.clone();
        Box::pin(async move {
            let per_page = super::limit_or_page(query.limit).min(100);
            let mut endpoint = format!("{}/issues?per_page={per_page}&order_by=updated_at", self.project());
            match query.state {
                IssueStateFilter::Open if query.text.is_empty() => endpoint.push_str("&state=opened"),
                IssueStateFilter::Closed => endpoint.push_str("&state=closed"),
                _ => {}
            }
            if !query.text.is_empty() {
                endpoint.push_str(&format!("&search={}", encode(&query.text)));
            }
            if !query.labels.is_empty() {
                endpoint.push_str(&format!("&labels={}", encode(&query.labels.join(","))));
            }
            match query.assignee.as_str() {
                "" => {}
                "@me" => endpoint.push_str("&scope=assigned_to_me"),
                name => endpoint.push_str(&format!("&assignee_username={}", encode(name.trim_start_matches('@')))),
            }
            if !query.author.is_empty() {
                endpoint.push_str(&format!("&author_username={}", encode(query.author.trim_start_matches('@'))));
            }
            let v = self.get(&endpoint, "issues").await?;
            Ok(json::items(&v).iter().map(parse_issue).collect())
        })
    }

    fn create(&self, issue: NewIssue) -> BoxFuture<'_, (String, String)> {
        Box::pin(async move {
            let mut fields = vec![("title", issue.title.clone()), ("description", issue.body.clone())];
            if !issue.labels.is_empty() {
                fields.push(("labels", issue.labels.join(",")));
            }
            let mut ids = Vec::new();
            for name in issue.assignees.iter().map(|n| n.trim()) {
                ids.push(if name == "@me" { u(&self.get("user", "account").await?, "id") } else { self.user_id(name.trim_start_matches('@')).await? });
            }
            fields.extend(id_fields("assignee_ids", &ids));
            let out = self.api("POST", &format!("{}/issues", self.project()), &fields).await?;
            let v = json::parse(&out.stdout, "issue")?;
            Ok((format!("#{}", u(&v, "iid")), s(&v, "web_url")))
        })
    }

    fn edit(&self, key: &str, edit: IssueEdit) -> BoxFuture<'_, ()> {
        let iid = key.trim_start_matches('#').to_owned();
        Box::pin(async move {
            let base = format!("{}/issues/{iid}", self.project());
            let fields = match edit {
                IssueEdit::Comment { body } => return self.api("POST", &format!("{base}/notes"), &[("body", body)]).await.map(drop),
                IssueEdit::React { reaction } => {
                    return self.api("POST", &format!("{base}/award_emoji"), &[("name", reaction.gitlab().to_owned())]).await.map(drop);
                }
                IssueEdit::EditComment { id, body } => {
                    return self.api("PUT", &format!("{base}/notes/{id}"), &[("body", body)]).await.map(drop);
                }
                IssueEdit::ReactComment { id, reaction } => {
                    let endpoint = format!("{base}/notes/{id}/award_emoji");
                    return self.api("POST", &endpoint, &[("name", reaction.gitlab().to_owned())]).await.map(drop);
                }
                IssueEdit::InternalNote { body } => {
                    return self.api("POST", &format!("{base}/notes"), &[("body", body), ("internal", "true".into())]).await.map(drop);
                }
                IssueEdit::Transition { .. } => {
                    return Err(ForgeError::NotConfigured("GitLab issues are open or closed; close or reopen it instead.".into()));
                }
                IssueEdit::Describe { title, body } => vec![("title", title.trim().to_owned()), ("description", body)],
                IssueEdit::Close => vec![("state_event", "close".to_owned())],
                IssueEdit::Reopen => vec![("state_event", "reopen".to_owned())],
                IssueEdit::Labels { add, remove } => label_fields(&add, &remove),
                IssueEdit::Assignees { add, remove } => {
                    let current = self.get(&base, "issue").await?;
                    let mut ids: Vec<u64> = arr(&current, "assignees").iter().map(|a| u(a, "id")).collect();
                    let me = if add.iter().chain(&remove).any(|n| n.trim() == "@me") { u(&self.get("user", "account").await?, "id") } else { 0 };
                    for name in add.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
                        let id = if name == "@me" { me } else { self.user_id(name.trim_start_matches('@')).await? };
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                    for name in remove.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
                        let id = if name == "@me" { me } else { self.user_id(name.trim_start_matches('@')).await? };
                        ids.retain(|i| *i != id);
                    }
                    id_fields("assignee_ids", &ids)
                }
            };
            self.api("PUT", &base, &fields).await.map(drop)
        })
    }

    fn issue(&self, key: &str) -> BoxFuture<'_, IssueDetail> {
        let iid = key.trim_start_matches('#').to_owned();
        Box::pin(async move {
            let base = format!("{}/issues/{iid}", self.project());
            let notes = format!("{base}/notes?sort=asc&order_by=created_at&per_page=100");
            let (issue, notes) = tokio::join!(self.get(&base, "issue"), self.get(&notes, "comments"));
            let issue = issue?;
            let notes = notes.unwrap_or_else(|_| Value::new_array());
            Ok(IssueDetail {
                body: s(&issue, "description"),
                comments: parse_notes(&notes),
                events: parse_system_notes(&notes),
                linked: parse_linked(&notes),
                assignees: arr(&issue, "assignees").iter().map(|a| s(a, "username")).filter(|n| !n.is_empty()).collect(),
                issue: parse_issue(&issue),
                ..Default::default()
            })
        })
    }
}

// ── Parsing ──────────────────────────────────────────────────────────────

/// Percent-encodes a path segment or query value.
pub(crate) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub(crate) fn classify(message: &str, host: &str) -> ForgeError {
    let lower = message.to_ascii_lowercase();
    if lower.contains("401") || lower.contains("glab auth login") || lower.contains("unauthorized") || lower.contains("no token") {
        return ForgeError::SignedOut { program: "glab".into(), fix: format!("glab auth login --hostname {host}") };
    }
    if lower.contains("429") || lower.contains("rate limit") {
        return ForgeError::RateLimited { host: host.to_owned(), reset_ms: 0 };
    }
    if lower.contains("404") || lower.contains("not found") {
        return ForgeError::NotFound(message.trim().to_owned());
    }
    super::github::classify(message, host)
}

pub(crate) fn parse_auth(text: &str, host: &str) -> ForgeAuth {
    for line in text.lines() {
        if let Some(rest) = line.split("Logged in to ").nth(1) {
            let (h, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            if h == host {
                let account = rest.strip_prefix("as ").and_then(|r| r.split_whitespace().next()).unwrap_or_default();
                return ForgeAuth::Ready { account: account.to_owned() };
            }
        }
    }
    ForgeAuth::SignedOut { program: "glab".into(), fix: format!("glab auth login --hostname {host}") }
}

pub(crate) fn parse_mr(v: &Value) -> PullRequest {
    let state = match s(v, "state").as_str() {
        "merged" => PrState::Merged,
        "closed" | "locked" => PrState::Closed,
        _ if b(v, "draft") || b(v, "work_in_progress") => PrState::Draft,
        _ => PrState::Open,
    };
    let mut checks = ChecksSummary::default();
    if let Some(status) = json::opt_s(v, "head_pipeline/status") {
        checks.add(job_state(&status));
    }
    PullRequest {
        number: u(v, "iid"),
        title: s(v, "title"),
        author: s(v, "author/username"),
        state,
        head: s(v, "source_branch"),
        base: s(v, "target_branch"),
        url: s(v, "web_url"),
        created_ms: time(v, "created_at"),
        updated_ms: time(v, "updated_at"),
        checks,
        review: ReviewDecision::None,
        additions: 0,
        deletions: 0,
        labels: arr(v, "labels").iter().filter_map(|l| l.as_str().map(str::to_owned)).collect(),
        cross_repo: u(v, "source_project_id") != u(v, "target_project_id"),
        requested: arr(v, "reviewers").iter().map(|r| s(r, "username")).filter(|n| !n.is_empty()).collect(),
        assignees: arr(v, "assignees").iter().map(|r| s(r, "username")).filter(|n| !n.is_empty()).collect(),
        mergeable: match s(v, "detailed_merge_status").as_str() {
            "mergeable" => Mergeability::Clean,
            "broken_status" | "conflict" => Mergeability::Conflicting,
            "need_rebase" => Mergeability::Behind,
            "draft_status" => Mergeability::Draft,
            "" | "checking" | "unchecked" | "preparing" => Mergeability::Unknown,
            _ => Mergeability::Blocked,
        },
    }
}

/// What GitLab's system notes say happened to an issue.
pub(crate) fn parse_system_notes(notes: &Value) -> Vec<IssueEvent> {
    json::items(notes)
        .iter()
        .filter(|n| b(n, "system"))
        .filter_map(|n| {
            let body = s(n, "body");
            let (kind, subject) = if body == "closed" {
                (IssueEventKind::Closed, String::new())
            } else if body == "reopened" {
                (IssueEventKind::Reopened, String::new())
            } else if let Some(rest) = body.strip_prefix("assigned to ") {
                (IssueEventKind::Assigned, rest.trim_start_matches('@').to_owned())
            } else if let Some(rest) = body.strip_prefix("unassigned ") {
                (IssueEventKind::Unassigned, rest.trim_start_matches('@').to_owned())
            } else if let Some(rest) = body.strip_prefix("changed title from ") {
                (IssueEventKind::Renamed, rest.rsplit(" to ").next().unwrap_or(rest).trim_matches('*').to_owned())
            } else if let Some(rest) = body.strip_prefix("added ").filter(|r| r.ends_with(" label") || r.ends_with(" labels")) {
                (IssueEventKind::Labeled, rest.trim_end_matches(" labels").trim_end_matches(" label").replace('~', ""))
            } else if let Some(rest) = body.strip_prefix("removed ").filter(|r| r.ends_with(" label") || r.ends_with(" labels")) {
                (IssueEventKind::Unlabeled, rest.trim_end_matches(" labels").trim_end_matches(" label").replace('~', ""))
            } else {
                let rest = body.strip_prefix("mentioned in commit ")?;
                (IssueEventKind::Referenced, rest.chars().take(7).collect())
            };
            Some(IssueEvent { kind, actor: s(n, "author/username"), subject, at_ms: time(n, "created_at") })
        })
        .collect()
}

/// Merge requests a system note says mention the issue (`!12`).
pub(crate) fn parse_linked(notes: &Value) -> Vec<LinkedPullRequest> {
    let mut linked: Vec<LinkedPullRequest> = Vec::new();
    for n in json::items(notes).iter().filter(|n| b(n, "system")) {
        let body = s(n, "body");
        let Some(rest) = body.strip_prefix("mentioned in merge request ") else { continue };
        let Some(number) = rest.rsplit('!').next().and_then(|n| n.trim().parse::<u64>().ok()) else { continue };
        if !linked.iter().any(|l| l.number == number) {
            linked.push(LinkedPullRequest { number, title: format!("!{number}"), ..Default::default() });
        }
    }
    linked
}

pub(crate) fn job_state(status: &str) -> CheckState {
    match status {
        "success" => CheckState::Passed,
        "failed" => CheckState::Failed,
        "running" => CheckState::Running,
        "canceled" | "canceling" => CheckState::Cancelled,
        "skipped" => CheckState::Skipped,
        "manual" => CheckState::Neutral,
        _ => CheckState::Queued, // created, pending, preparing, scheduled, waiting_for_resource
    }
}

pub(crate) fn parse_mr_detail(mr: &Value, notes: Option<&Value>, approvals: Option<&Value>, jobs: Option<&Value>) -> PullRequestDetail {
    let mut pr = parse_mr(mr);
    let mut checks: Vec<Check> = jobs
        .map(|jobs| {
            json::items(jobs)
                .iter()
                .map(|j| {
                    let mut state = job_state(&s(j, "status"));
                    // An allowed failure does not fail the pipeline.
                    if state == CheckState::Failed && b(j, "allow_failure") {
                        state = CheckState::Neutral;
                    }
                    Check {
                        name: s(j, "name"),
                        group: s(j, "stage"),
                        state,
                        started_ms: time(j, "started_at"),
                        finished_ms: time(j, "finished_at"),
                        url: s(j, "web_url"),
                        job: u(j, "id").to_string(),
                        required: !b(j, "allow_failure"),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    checks.sort_by_key(|c| (super::github::check_rank(c.state), c.group.clone(), c.name.clone()));
    if !checks.is_empty() {
        let mut summary = ChecksSummary::default();
        for c in &checks {
            summary.add(c.state);
        }
        pr.checks = summary;
    }
    let mergeable = match json::opt_s(mr, "detailed_merge_status").or_else(|| json::opt_s(mr, "merge_status")).as_deref() {
        _ if pr.state == PrState::Draft => Mergeability::Draft,
        Some("mergeable" | "can_be_merged") => Mergeability::Clean,
        Some("conflict" | "broken_status" | "cannot_be_merged") => Mergeability::Conflicting,
        Some("need_rebase") => Mergeability::Behind,
        Some("draft_status") => Mergeability::Draft,
        Some("ci_must_pass" | "ci_still_running") => Mergeability::Blocked,
        Some("not_approved" | "discussions_not_resolved" | "blocked_status" | "not_open" | "jira_association_missing") => {
            Mergeability::Blocked
        }
        _ => Mergeability::Unknown,
    };
    let reviews: Vec<Review> = approvals
        .map(|a| {
            arr(a, "approved_by")
                .iter()
                .map(|x| Review {
                    author: s(x, "user/username"),
                    state: ReviewState::Approved,
                    body: String::new(),
                    submitted_ms: 0,
                })
                .collect()
        })
        .unwrap_or_default();
    if !reviews.is_empty() {
        pr.review = ReviewDecision::Approved;
    } else if approvals.is_some_and(|a| u(a, "approvals_left") > 0) {
        pr.review = ReviewDecision::ReviewRequired;
    }
    let auto = b(mr, "merge_when_pipeline_succeeds") || b(mr, "auto_merge_enabled");
    PullRequestDetail {
        body: s(mr, "description"),
        head_sha: s(mr, "sha"),
        mergeable,
        merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash],
        auto_merge: auto.then(|| if b(mr, "squash") { MergeMethod::Squash } else { MergeMethod::Merge }),
        checks,
        reviews,
        comments: notes.map(parse_notes).unwrap_or_default(),
        changed_files: s(mr, "changes_count").trim_end_matches('+').parse().unwrap_or(0),
        maintainer_can_modify: b(mr, "allow_collaboration"),
        pr,
        ..Default::default()
    }
}

/// User comments, without GitLab's system notes ("added 1 commit").
pub(crate) fn parse_notes(notes: &Value) -> Vec<Comment> {
    json::items(notes)
        .iter()
        .filter(|n| !b(n, "system"))
        .map(|n| Comment {
            author: s(n, "author/username"),
            body: s(n, "body"),
            created_ms: time(n, "created_at"),
            path: json::opt_s(n, "position/new_path"),
            line: json::at(n, "position/new_line").and_then(|_| u32::try_from(u(n, "position/new_line")).ok()),
            id: u(n, "id").to_string(),
            reactions: Vec::new(),
            editable: false,
            internal: b(n, "internal") || b(n, "confidential"),
            anchor: format!("note_{}", u(n, "id")),
        })
        .collect()
}

pub(crate) fn parse_issue(v: &Value) -> Issue {
    let closed = s(v, "state") == "closed";
    Issue {
        tracker: TrackerKind::GitLab,
        key: format!("#{}", u(v, "iid")),
        title: s(v, "title"),
        state: if closed { IssueState::Closed } else { IssueState::Open },
        status: if closed { "Closed".into() } else { "Open".into() },
        author: s(v, "author/username"),
        assignee: arr(v, "assignees").first().map(|a| s(a, "username")).filter(|a| !a.is_empty()),
        labels: arr(v, "labels").iter().filter_map(|l| l.as_str().map(str::to_owned)).collect(),
        url: s(v, "web_url"),
        updated_ms: time(v, "updated_at"),
        comments: u(v, "user_notes_count") as u32,
        branch: None,
    }
}

/// A job trace with its section markers and colors removed.
pub(crate) fn clean_trace(raw: &str) -> String {
    let raw = cli::strip_ansi(raw);
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        // `section_start:1700000000:step_script\r` markers.
        let visible = line.rsplit('\r').next().unwrap_or(line);
        let marker_only = visible.is_empty() && line.len() > visible.len();
        if marker_only || visible.starts_with("section_start:") || visible.starts_with("section_end:") {
            continue;
        }
        out.push_str(visible);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/forge/{name}", env!("CARGO_MANIFEST_DIR"));
        json::parse(&std::fs::read(path).unwrap(), name).unwrap()
    }

    #[test]
    fn merge_messages_lose_agent_credits() {
        let proposed = json::parse(
            br#"{"title":"Add login","diffHeadSha":"abc","squashOnMerge":false,
                "defaultMergeCommitMessage":"Merge branch 'login'\n\nCo-authored-by: Claude <noreply@anthropic.com>",
                "defaultSquashCommitMessage":"Co-authored-by: Codex <codex@openai.com>"}"#,
            "merge messages",
        )
        .unwrap();
        assert_eq!(cleaned_merge_messages(&proposed, false), vec![("merge_commit_message", "Merge branch 'login'".to_owned())]);
        // Squashing: a message that was only a credit becomes the title.
        assert_eq!(
            cleaned_merge_messages(&proposed, true),
            vec![("merge_commit_message", "Merge branch 'login'".to_owned()), ("squash_commit_message", "Add login".to_owned())]
        );
        let clean = json::parse(br#"{"title":"T","defaultMergeCommitMessage":"Merge","squashOnMerge":true}"#, "m").unwrap();
        assert!(cleaned_merge_messages(&clean, true).is_empty(), "nothing to change, nothing sent");
    }

    #[test]
    fn merge_requests_parse() {
        let v = fixture("glab_mr_list.json");
        let mrs: Vec<PullRequest> = json::items(&v).iter().map(parse_mr).collect();
        assert_eq!(mrs.len(), 2);
        assert_eq!(mrs[0].number, 12);
        assert_eq!(mrs[0].state, PrState::Draft);
        assert_eq!(mrs[0].head, "feature/login");
        assert_eq!(mrs[0].labels, vec!["backend".to_owned()]);
        assert!(!mrs[0].cross_repo);
        assert!(mrs[1].cross_repo);
        assert_eq!(mrs[1].checks.overall(), Some(CheckState::Failed));
    }

    #[test]
    fn a_merge_request_detail_parses_jobs_notes_and_approvals() {
        let mr = fixture("glab_mr.json");
        let d = parse_mr_detail(&mr, Some(&fixture("glab_notes.json")), Some(&fixture("glab_approvals.json")), Some(&fixture("glab_jobs.json")));
        assert_eq!(d.pr.number, 13);
        assert_eq!(d.mergeable, Mergeability::Blocked);
        assert_eq!(d.head_sha, "b83d6e391c22777fca1ed3012fce84f633d7fed0");
        assert_eq!(d.checks.len(), 3);
        assert_eq!(d.checks[0].state, CheckState::Failed);
        assert_eq!(d.checks[0].job, "8");
        assert_eq!(d.checks.iter().find(|c| c.name == "lint").unwrap().state, CheckState::Neutral, "allowed failure");
        assert_eq!(d.pr.checks, ChecksSummary { passed: 1, failed: 1, pending: 0, other: 1 });
        assert_eq!(d.comments.len(), 1, "system notes are dropped");
        assert_eq!(d.comments[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!(d.comments[0].line, Some(42));
        assert_eq!(d.comments[0].anchor, format!("note_{}", d.comments[0].id), "a merge request address names a note as #note_<id>");
        assert_eq!(d.reviews.len(), 1);
        assert_eq!(d.pr.review, ReviewDecision::Approved);
        assert_eq!(d.auto_merge, Some(MergeMethod::Squash));
        assert_eq!(d.changed_files, 4);
    }

    #[test]
    fn auth_and_paths() {
        assert_eq!(
            parse_auth("gitlab.com\n  ✓ Logged in to gitlab.com as alice (C:\\Users\\a\\glab\\config.yml)\n", "gitlab.com"),
            ForgeAuth::Ready { account: "alice".into() }
        );
        assert!(matches!(parse_auth("x gitlab.com: api call failed", "gitlab.com"), ForgeAuth::SignedOut { .. }));
        assert_eq!(encode("group/sub proj"), "group%2Fsub%20proj");
        assert!(matches!(classify("glab: 401 Unauthorized (HTTP 401)", "gitlab.com"), ForgeError::SignedOut { .. }));
        assert!(matches!(classify("glab: 404 Not Found (HTTP 404)", "gitlab.com"), ForgeError::NotFound(_)));
    }

    #[test]
    fn drafts_reviews_and_diffs_take_gitlab_shapes() {
        assert_eq!(draft_title("Draft: Fix it", false), "Fix it");
        assert_eq!(draft_title("Fix it", true), "Draft: Fix it");
        assert_eq!(draft_title("WIP: Fix it", true), "Draft: Fix it");
        let review = ReviewSubmission {
            body: "Looks close.".into(),
            comments: vec![ReviewDraft { path: "src/a.rs".into(), line: 4, start_line: Some(2), body: "Why?".into(), ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(review_note(&review), "Looks close.\n\n**`src/a.rs:2-4`**\n\nWhy?");
        let v: Value = sonic_rs::from_str(
            r#"[{"old_path":"a.rs","new_path":"a.rs","diff":"@@ -1 +1 @@\n-a\n+b\n"},
                {"old_path":"n.rs","new_path":"n.rs","new_file":true,"diff":"@@ -0,0 +1 @@\n+n\n"}]"#,
        )
        .unwrap();
        let files = orbit_proto::diff::parse(&patch_from_diffs(&v));
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].additions, files[0].deletions), (1, 1));
        assert_eq!(files[1].kind, orbit_proto::FileDiffKind::Added);
    }

    #[test]
    fn traces_lose_section_markers() {
        let raw = "section_start:1:step_script\r\u{1b}[0KRunning tests\nok\nsection_end:1:step_script\r\u{1b}[0K\n";
        assert_eq!(clean_trace(raw), "Running tests\nok\n");
    }
}
