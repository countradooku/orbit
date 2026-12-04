//! GitHub through the user's own `gh`: JSON output, no token of Orbit's.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use orbit_proto::*;
use sonic_rs::Value;
use tokio::sync::Semaphore;

use super::cli::{self, Call, Output};
use super::json::{self, arr, b, s, time, u};
use super::{BoxFuture, ForgeError, ForgeHost, IssueTracker, MergeRequest, OpenRequest, ReviewSubmission};

const TIMEOUT: Duration = Duration::from_secs(45);

const PR_FIELDS: &str = "number,title,author,state,isDraft,headRefName,baseRefName,url,createdAt,updatedAt,\
statusCheckRollup,reviewDecision,additions,deletions,labels,isCrossRepository,reviewRequests,assignees,mergeStateStatus";
/// A list's fields without the two GitHub computes per pull request: on a
/// busy repository (zed has hundreds open) asking for those across a whole
/// page times out at GitHub's gateway.
const PR_LIGHT_FIELDS: &str = "number,title,author,state,isDraft,headRefName,baseRefName,url,createdAt,updatedAt,\
reviewDecision,additions,deletions,labels,isCrossRepository,reviewRequests,assignees";
const PR_HEAVY_FIELDS: &str = "number,statusCheckRollup,mergeStateStatus";
/// How many of the newest pull requests get checks and mergeability when
/// the whole page couldn't.
const PR_HEAVY_LIMIT: u32 = 25;
/// Repositories (as `repo_arg`) whose full list GitHub's gateway gave up
/// on this run: later lists skip straight to the light read instead of
/// waiting out the failure again.
static TOO_BUSY: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(Default::default);
const PR_DETAIL_FIELDS: &str =
    "body,headRefOid,mergeable,autoMergeRequest,reviews,comments,changedFiles,maintainerCanModify,reactionGroups,commits";
const ISSUE_FIELDS: &str = "number,title,state,author,assignees,labels,url,updatedAt";

/// What the detail reads beyond `gh pr view`: review threads with their
/// comments, the merge queue, and which checks branch protection requires.
const DETAIL_QUERY: &str = "query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){\
pullRequest(number:$number){isInMergeQueue \
reviewThreads(first:100){nodes{id isResolved isOutdated path line originalLine diffSide \
comments(first:50){nodes{id body createdAt viewerDidAuthor author{login} reactionGroups{content viewerHasReacted users{totalCount}}}}}} \
commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100){nodes{__typename \
... on CheckRun{name isRequired(pullRequestNumber:$number)} \
... on StatusContext{context isRequired(pullRequestNumber:$number)}}}}}}}}}}";

pub(crate) struct GitHub {
    pub gh: PathBuf,
    pub repo: ForgeRepo,
    pub root: PathBuf,
    pub permits: Arc<Semaphore>,
    /// `GH_TOKEN` for the chosen account or saved token; empty uses gh's
    /// active login.
    pub env: Vec<(String, String)>,
    /// The login chosen in Settings; empty for gh's active one.
    pub account: String,
}

impl GitHub {
    /// `owner/name`, or `host/owner/name` for GitHub Enterprise.
    fn repo_arg(&self) -> String {
        if self.repo.host == "github.com" { self.repo.path.clone() } else { format!("{}/{}", self.repo.host, self.repo.path) }
    }

    async fn run(&self, args: Vec<String>, stdin: Option<&[u8]>) -> Result<Output, ForgeError> {
        let call = Call { name: "gh", program: &self.gh, cwd: &self.root, args, stdin, timeout: TIMEOUT, env: &self.env };
        let out = cli::run(&self.permits, call).await?;
        if out.ok() { Ok(out) } else { Err(classify(&out.message(), &self.repo.host)) }
    }

    async fn json(&self, args: Vec<String>, what: &str) -> Result<Value, ForgeError> {
        let out = self.run(args, None).await?;
        json::parse(&out.stdout, what)
    }

    fn args(&self, parts: &[&str]) -> Vec<String> {
        let mut args: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
        args.push("--repo".into());
        args.push(self.repo_arg());
        args
    }

    /// The token gh signs in with: the chosen account's or the saved one,
    /// else gh's active login's.
    async fn token(&self) -> Result<String, ForgeError> {
        if let Some((_, token)) = self.env.iter().find(|(name, _)| name == "GH_TOKEN") {
            return Ok(token.clone());
        }
        let args = ["auth", "token", "--hostname", self.repo.host.as_str()].map(str::to_owned).to_vec();
        let token = self.run(args, None).await?.stdout_text().trim().to_owned();
        if token.is_empty() {
            return Err(ForgeError::SignedOut { program: "gh".into(), fix: format!("gh auth login --hostname {}", self.repo.host) });
        }
        Ok(token)
    }

    /// `gh api` against this repository's host.
    async fn api(&self, method: &str, endpoint: &str, input: Option<&[u8]>) -> Result<Output, ForgeError> {
        let mut args = vec!["api".to_owned(), "-X".into(), method.into(), endpoint.to_owned()];
        if self.repo.host != "github.com" {
            args.extend(["--hostname".into(), self.repo.host.clone()]);
        }
        if input.is_some() {
            args.extend(["--input".into(), "-".into()]);
        }
        self.run(args, input).await
    }

    /// A GraphQL query with `owner`, `name` and the given variables.
    async fn graphql(&self, query: &str, vars: &[(&str, String)]) -> Result<Value, ForgeError> {
        let (owner, name) = self.repo.path.split_once('/').unwrap_or((&self.repo.path, ""));
        let mut args = vec!["api".to_owned(), "graphql".into(), "-f".into(), format!("query={query}")];
        for (key, value) in [("owner", owner.to_owned()), ("name", name.to_owned())].iter().chain(vars.iter().map(|(k, v)| (*k, v.clone())).collect::<Vec<_>>().iter())
        {
            let flag = if value.parse::<i64>().is_ok() { "-F" } else { "-f" };
            args.extend([flag.to_owned(), format!("{key}={value}")]);
        }
        if self.repo.host != "github.com" {
            args.extend(["--hostname".into(), self.repo.host.clone()]);
        }
        let out = self.run(args, None).await?;
        let v = json::parse(&out.stdout, "GitHub's answer")?;
        if let Some(error) = arr(&v, "errors").first() {
            return Err(classify(&s(error, "message"), &self.repo.host));
        }
        Ok(v)
    }

    /// A mutation by node id.
    async fn mutate(&self, mutation: &str, vars: &[(&str, String)]) -> Result<Value, ForgeError> {
        let mut args = vec!["api".to_owned(), "graphql".into(), "-f".into(), format!("query={mutation}")];
        for (key, value) in vars {
            args.extend(["-f".to_owned(), format!("{key}={value}")]);
        }
        if self.repo.host != "github.com" {
            args.extend(["--hostname".into(), self.repo.host.clone()]);
        }
        let out = self.run(args, None).await?;
        let v = json::parse(&out.stdout, "GitHub's answer")?;
        match arr(&v, "errors").first() {
            Some(error) => Err(classify(&s(error, "message"), &self.repo.host)),
            None => Ok(v),
        }
    }

    /// Workflow runs of `head` waiting for a maintainer's approval.
    async fn waiting_runs(&self, head: &str) -> Vec<String> {
        if head.is_empty() {
            return Vec::new();
        }
        let endpoint = format!("repos/{}/actions/runs?status=action_required&head_sha={head}&per_page=50", self.repo.path);
        let Ok(out) = self.api("GET", &endpoint, None).await else { return Vec::new() };
        let Ok(v) = json::parse(&out.stdout, "workflow runs") else { return Vec::new() };
        arr(&v, "workflow_runs").iter().map(|r| u(r, "id").to_string()).filter(|id| id != "0").collect()
    }

    async fn merge_methods(&self) -> Vec<MergeMethod> {
        let args = vec![
            "repo".into(),
            "view".into(),
            self.repo_arg(),
            "--json".into(),
            "mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed".into(),
        ];
        match self.json(args, "repository settings").await {
            Ok(v) => parse_merge_methods(&v),
            Err(_) => Vec::new(),
        }
    }
}

impl ForgeHost for GitHub {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitHub
    }

    fn auth(&self) -> BoxFuture<'_, ForgeAuth> {
        Box::pin(async move {
            let call = Call {
                name: "gh",
                program: &self.gh,
                cwd: &self.root,
                args: vec!["auth".into(), "status".into(), "--hostname".into(), self.repo.host.clone()],
                stdin: None,
                timeout: Duration::from_secs(20),
                env: &self.env,
            };
            let out = cli::run(&self.permits, call).await?;
            let text = format!("{}\n{}", out.stdout_text(), out.stderr);
            let auth = parse_auth(&text, &self.repo.host);
            if self.account.is_empty() || !self.env.is_empty() {
                return Ok(match auth {
                    // A token from `gh auth token --user` is that account's.
                    ForgeAuth::Ready { .. } if !self.account.is_empty() => ForgeAuth::Ready { account: self.account.clone() },
                    other => other,
                });
            }
            Ok(auth)
        })
    }

    fn accounts(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            // gh's own logins, whatever token this call would use.
            let call = Call {
                name: "gh",
                program: &self.gh,
                cwd: &self.root,
                args: vec!["auth".into(), "status".into(), "--hostname".into(), self.repo.host.clone()],
                stdin: None,
                timeout: Duration::from_secs(20),
                env: &[],
            };
            let out = cli::run(&self.permits, call).await?;
            let mut accounts = parse_accounts(&format!("{}\n{}", out.stdout_text(), out.stderr), &self.repo.host);
            if let Some(ix) = accounts.iter().position(|a| *a == self.account) {
                let chosen = accounts.remove(ix);
                accounts.insert(0, chosen);
            }
            Ok(accounts)
        })
    }

    fn pull_requests(&self, filter: PrFilter, limit: u32) -> BoxFuture<'_, Vec<PullRequest>> {
        Box::pin(async move {
            let list = |fields: &str, limit: u32| {
                let limit = limit.to_string();
                let mut args = self.args(&["pr", "list", "--limit", &limit, "--json", fields]);
                let open_search = |q: &str| ["--state".to_owned(), "open".into(), "--search".into(), q.to_owned()];
                match filter {
                    PrFilter::Open => args.extend(["--state".into(), "open".into()]),
                    PrFilter::Mine => args.extend(open_search("involves:@me")),
                    PrFilter::ReviewRequested => args.extend(open_search("review-requested:@me")),
                    PrFilter::Authored => args.extend(open_search("author:@me")),
                    PrFilter::Assigned => args.extend(open_search("assignee:@me")),
                    PrFilter::Merged => args.extend(["--state".into(), "merged".into()]),
                    PrFilter::Closed => args.extend(["--state".into(), "closed".into()]),
                }
                args
            };
            let key = self.repo_arg();
            let known_busy = TOO_BUSY.lock().is_ok_and(|busy| busy.contains(&key));
            let full = if known_busy {
                None
            } else {
                match self.json(list(PR_FIELDS, limit), "pull requests").await {
                    Ok(v) => Some(v),
                    Err(err) if gateway_failed(&err) => None,
                    Err(err) => return Err(err),
                }
            };
            let mut prs: Vec<PullRequest> = match full {
                Some(v) => json::items(&v).iter().map(parse_pr).collect(),
                None => {
                    if let Ok(mut busy) = TOO_BUSY.lock() {
                        busy.insert(key);
                    }
                    // The page without checks, then checks for the newest
                    // ones; a list without them beats no list.
                    let v = self.json(list(PR_LIGHT_FIELDS, limit), "pull requests").await?;
                    let mut prs: Vec<PullRequest> = json::items(&v).iter().map(parse_pr).collect();
                    match self.json(list(PR_HEAVY_FIELDS, limit.min(PR_HEAVY_LIMIT)), "pull request checks").await {
                        Ok(heavy) => fill_checks(&mut prs, json::items(&heavy)),
                        Err(err) => log::warn!("pull request checks: {err}"),
                    }
                    prs
                }
            };
            if filter == PrFilter::Closed {
                // `closed` includes merged ones; those have their own list.
                prs.retain(|p| p.state == PrState::Closed);
            }
            Ok(prs)
        })
    }

    fn pull_request_for_branch(&self, branch: &str) -> BoxFuture<'_, Option<PullRequest>> {
        let branch = branch.to_owned();
        Box::pin(async move {
            let args = self.args(&["pr", "list", "--head", &branch, "--state", "all", "--limit", "5", "--json", PR_FIELDS]);
            let v = self.json(args, "pull requests").await?;
            let mut prs: Vec<PullRequest> = json::items(&v).iter().map(parse_pr).filter(|p| !p.cross_repo).collect();
            // An open one wins over an old merged one (T3 Code #4970).
            prs.sort_by_key(|p| (!p.state.is_open(), std::cmp::Reverse(p.updated_ms)));
            Ok(prs.into_iter().next())
        })
    }

    fn pull_request(&self, number: u64) -> BoxFuture<'_, PullRequestDetail> {
        Box::pin(async move {
            let fields = format!("{PR_FIELDS},{PR_DETAIL_FIELDS}");
            let n = number.to_string();
            let detail = self.json(self.args(&["pr", "view", &n, "--json", &fields]), "pull request");
            let vars = [("number", n.clone())];
            let extra = self.graphql(DETAIL_QUERY, &vars);
            let (detail, methods, extra) = tokio::join!(detail, self.merge_methods(), extra);
            let mut detail = parse_pr_detail(&detail?, methods);
            // Threads and required checks are extras: a token without the
            // scope still shows the rest.
            if let Ok(extra) = extra {
                apply_detail_extras(&mut detail, &extra);
            }
            if detail.pr.cross_repo && detail.pr.state.is_open() {
                detail.waiting_runs = self.waiting_runs(&detail.head_sha).await;
            }
            Ok(detail)
        })
    }

    fn merge(&self, req: MergeRequest) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let n = req.number.to_string();
            let method = match req.method {
                MergeMethod::Merge => "--merge",
                MergeMethod::Squash => "--squash",
                MergeMethod::Rebase => "--rebase",
            };
            // Never `--delete-branch`: gh would also switch and delete the
            // local branch in the user's checkout. The remote branch is
            // deleted through the API instead.
            let mut args = self.args(&["pr", "merge", &n, method]);
            if req.auto {
                args.push("--auto".into());
            }
            let mut head_sha = req.head_sha.clone();
            if req.remove_credits && !req.auto && req.method != MergeMethod::Rebase
                && let Some((body, head)) = self.merge_body(req.number, req.method).await
            {
                let cleaned = super::credits::remove_agent_credits(&body);
                if cleaned != body {
                    args.extend(["--body".into(), cleaned]);
                    // The message was read for this head: merge only that.
                    if head_sha.is_empty() {
                        head_sha = head;
                    }
                }
            }
            if !head_sha.is_empty() {
                args.extend(["--match-head-commit".into(), head_sha]);
            }
            self.run(args, None).await?;
            if req.delete_branch && !req.auto && !req.head.is_empty() && !req.cross_repo {
                let path = format!("repos/{}/git/refs/heads/{}", self.repo.path, req.head);
                let mut args = vec!["api".into(), "-X".into(), "DELETE".into(), path];
                if self.repo.host != "github.com" {
                    args.extend(["--hostname".into(), self.repo.host.clone()]);
                }
                // Already gone (the repository deletes merged branches) is fine.
                if let Err(e) = self.run(args, None).await
                    && !matches!(e, ForgeError::NotFound(_))
                    && !e.to_string().contains("Reference does not exist")
                {
                    log::warn!("deleting the merged branch failed: {e}");
                }
            }
            Ok(())
        })
    }

    fn disable_auto_merge(&self, number: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let n = number.to_string();
            self.run(self.args(&["pr", "merge", &n, "--disable-auto"]), None).await.map(|_| ())
        })
    }

    fn failed_log(&self, check: &Check) -> BoxFuture<'_, String> {
        let job = check.job.clone();
        Box::pin(async move {
            if job.is_empty() {
                return Ok(String::new());
            }
            let out = self.run(self.args(&["run", "view", "--job", &job, "--log-failed"]), None).await?;
            Ok(clean_actions_log(&out.stdout_text()))
        })
    }

    fn pr_ref(&self, number: u64) -> String {
        format!("refs/pull/{number}/head")
    }

    fn diff(&self, number: u64) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let n = number.to_string();
            let out = self.run(self.args(&["pr", "diff", &n, "--color", "never"]), None).await?;
            Ok(out.stdout_text())
        })
    }

    fn submit_review(&self, number: u64, review: ReviewSubmission) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let endpoint = format!("repos/{}/pulls/{number}/reviews", self.repo.path);
            let body = review_json(&review);
            self.api("POST", &endpoint, Some(body.as_bytes())).await.map(|_| ())
        })
    }

    fn job_log(&self, check: &Check) -> BoxFuture<'_, String> {
        let job = check.job.clone();
        Box::pin(async move {
            let out = self.run(self.args(&["run", "view", "--job", &job, "--log"]), None).await?;
            Ok(clean_actions_log(&out.stdout_text()))
        })
    }

    fn rerun(&self, checks: Vec<Check>, failed_only: bool) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let mut runs: Vec<String> = checks.iter().filter_map(|c| actions_run(&c.url)).collect();
            runs.sort();
            runs.dedup();
            if runs.is_empty() {
                return Err(ForgeError::NotConfigured("These checks don’t run on GitHub Actions; rerun them where they ran.".into()));
            }
            for run in runs {
                let mut args = self.args(&["run", "rerun", &run]);
                if failed_only {
                    args.push("--failed".into());
                }
                self.run(args, None).await?;
            }
            Ok(())
        })
    }

    fn edit(&self, number: u64, edit: PrEdit) -> BoxFuture<'_, Option<String>> {
        Box::pin(async move {
            let n = number.to_string();
            match edit {
                PrEdit::Describe { title, body } => {
                    let args = self.args(&["pr", "edit", &n, "--title", title.trim(), "--body-file", "-"]);
                    self.run(args, Some(body.as_bytes())).await.map(|_| None)
                }
                PrEdit::Comment { body } => {
                    self.run(self.args(&["pr", "comment", &n, "--body-file", "-"]), Some(body.as_bytes())).await.map(|_| None)
                }
                PrEdit::Labels { add, remove } => {
                    let args = labels_args(self.args(&["pr", "edit", &n]), &add, &remove, "--add-label", "--remove-label");
                    self.run(args, None).await.map(|_| None)
                }
                PrEdit::RequestReviewers { reviewers } => {
                    let args = labels_args(self.args(&["pr", "edit", &n]), &reviewers, &[], "--add-reviewer", "");
                    self.run(args, None).await.map(|_| None)
                }
                PrEdit::React { reaction } => {
                    let body = format!(r#"{{"content":"{}"}}"#, reaction.github());
                    let endpoint = format!("repos/{}/issues/{number}/reactions", self.repo.path);
                    self.api("POST", &endpoint, Some(body.as_bytes())).await.map(|_| None)
                }
                PrEdit::Revert => {
                    let out = self.run(self.args(&["pr", "revert", &n]), None).await?;
                    Ok(first_url(&out.stdout_text()))
                }
                PrEdit::EditComment { id, body } => self.edit_comment(&id, &body).await.map(|_| None),
                PrEdit::ReactComment { id, reaction } => self.react(&id, reaction).await.map(|_| None),
                PrEdit::Reply { thread, body } => {
                    let m = "mutation($thread:ID!,$body:String!){addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$thread,body:$body}){comment{id}}}";
                    self.mutate(m, &[("thread", thread), ("body", body)]).await.map(|_| None)
                }
                PrEdit::Resolve { thread, resolved } => {
                    let m = if resolved {
                        "mutation($thread:ID!){resolveReviewThread(input:{threadId:$thread}){thread{id}}}"
                    } else {
                        "mutation($thread:ID!){unresolveReviewThread(input:{threadId:$thread}){thread{id}}}"
                    };
                    self.mutate(m, &[("thread", thread)]).await.map(|_| None)
                }
                PrEdit::MaintainerEdits { allow } => {
                    let body = format!(r#"{{"maintainer_can_modify":{allow}}}"#);
                    let endpoint = format!("repos/{}/pulls/{number}", self.repo.path);
                    self.api("PATCH", &endpoint, Some(body.as_bytes())).await.map(|_| None)
                }
            }
        })
    }

    fn counts(&self) -> BoxFuture<'_, Vec<(PrFilter, u32)>> {
        Box::pin(async move {
            let repo = format!("repo:{} is:pr is:open", self.repo.path);
            let lists = [
                (PrFilter::Open, ""),
                (PrFilter::Mine, " involves:@me"),
                (PrFilter::ReviewRequested, " review-requested:@me"),
                (PrFilter::Authored, " author:@me"),
                (PrFilter::Assigned, " assignee:@me"),
            ];
            let mut query = String::from("query{");
            for (ix, (_, q)) in lists.iter().enumerate() {
                query.push_str(&format!("c{ix}:search(type:ISSUE,first:0,query:{}){{issueCount}} ", json::quote(&format!("{repo}{q}"))));
            }
            query.push('}');
            let mut args = vec!["api".to_owned(), "graphql".into(), "-f".into(), format!("query={query}")];
            if self.repo.host != "github.com" {
                args.extend(["--hostname".into(), self.repo.host.clone()]);
            }
            let v = self.json(args, "counts").await?;
            Ok(lists.iter().enumerate().map(|(ix, (f, _))| (*f, u(&v, &format!("data/c{ix}/issueCount")) as u32)).collect())
        })
    }

    fn candidates(&self, kind: CandidateKind) -> BoxFuture<'_, Vec<PickerItem>> {
        Box::pin(async move {
            if kind == CandidateKind::Labels {
                let v = self.json(self.args(&["label", "list", "--limit", "200", "--json", "name,color,description"]), "labels").await?;
                return Ok(json::items(&v)
                    .iter()
                    .map(|l| PickerItem { name: s(l, "name"), detail: s(l, "description"), color: s(l, "color") })
                    .collect());
            }
            // People who can be assigned can also be asked to review.
            let out = self.api("GET", &format!("repos/{}/assignees?per_page=100", self.repo.path), None).await?;
            let v = json::parse(&out.stdout, "people")?;
            let mut people: Vec<PickerItem> =
                json::items(&v).iter().map(|p| PickerItem { name: s(p, "login"), ..Default::default() }).filter(|p| !p.name.is_empty()).collect();
            if kind == CandidateKind::Reviewers
                && let Some((owner, _)) = self.repo.path.split_once('/')
                && let Ok(out) = self.api("GET", &format!("orgs/{owner}/teams?per_page=100"), None).await
                && let Ok(v) = json::parse(&out.stdout, "teams")
            {
                people.extend(json::items(&v).iter().map(|t| PickerItem {
                    name: format!("{owner}/{}", s(t, "slug")),
                    detail: s(t, "name"),
                    color: String::new(),
                }));
            }
            Ok(people)
        })
    }

    fn approve_runs(&self, runs: Vec<String>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            for run in runs {
                self.api("POST", &format!("repos/{}/actions/runs/{run}/approve", self.repo.path), None).await?;
            }
            Ok(())
        })
    }

    fn media_address<'a>(&'a self, url: &'a str) -> BoxFuture<'a, String> {
        Box::pin(async move {
            if !is_upload(url, &self.repo.host) {
                return Ok(url.to_owned());
            }
            let token = self.token().await?;
            // HEAD: the answer is the redirect, not the video.
            let response = super::http::send("HEAD", url, &[("authorization", format!("token {token}"))], None).await?;
            match response.status {
                300..=399 => response
                    .location
                    .filter(|l| l.starts_with("https://"))
                    .ok_or_else(|| ForgeError::Failed(format!("{} redirected the upload without saying where.", self.repo.host))),
                200..=299 => Ok(url.to_owned()),
                401 | 403 | 404 => Err(ForgeError::NotFound("The upload isn’t there, or this sign-in can’t see it.".into())),
                code => Err(ForgeError::Failed(format!("{} answered {code} for the upload.", self.repo.host))),
            }
        })
    }

    fn commit_diff(&self, sha: &str) -> BoxFuture<'_, String> {
        let sha = sha.to_owned();
        Box::pin(async move {
            let mut args = vec![
                "api".to_owned(),
                "-H".into(),
                "Accept: application/vnd.github.diff".into(),
                format!("repos/{}/commits/{sha}", self.repo.path),
            ];
            if self.repo.host != "github.com" {
                args.extend(["--hostname".into(), self.repo.host.clone()]);
            }
            Ok(self.run(args, None).await?.stdout_text())
        })
    }

    fn retarget(&self, number: u64, base: &str) -> BoxFuture<'_, ()> {
        let base = base.to_owned();
        Box::pin(async move { self.run(self.args(&["pr", "edit", &number.to_string(), "--base", &base]), None).await.map(drop) })
    }

    fn open(&self, request: OpenRequest) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let mut args = self.args(&["pr", "create", "--title", request.title.trim(), "--body-file", "-", "--head", &request.head]);
            if !request.base.is_empty() {
                args.extend(["--base".into(), request.base.clone()]);
            }
            if request.draft {
                args.push("--draft".into());
            }
            let out = self.run(args, Some(request.body.as_bytes())).await?;
            first_url(&out.stdout_text()).ok_or_else(|| ForgeError::Parse("gh didn’t print the new pull request’s address.".into()))
        })
    }

    fn update(&self, number: u64, action: PrAction, head: String) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let n = number.to_string();
            match action {
                PrAction::MarkReady => self.run(self.args(&["pr", "ready", &n]), None).await.map(drop),
                PrAction::MarkDraft => self.run(self.args(&["pr", "ready", &n, "--undo"]), None).await.map(drop),
                PrAction::Close => self.run(self.args(&["pr", "close", &n]), None).await.map(drop),
                PrAction::Reopen => self.run(self.args(&["pr", "reopen", &n]), None).await.map(drop),
                PrAction::UpdateBranch => {
                    self.api("PUT", &format!("repos/{}/pulls/{number}/update-branch", self.repo.path), None).await.map(drop)
                }
                PrAction::RebaseBranch => self.run(self.args(&["pr", "update-branch", &n, "--rebase"]), None).await.map(drop),
                PrAction::DeleteBranch => {
                    if head.is_empty() {
                        return Err(ForgeError::NotFound("The pull request has no branch to delete.".into()));
                    }
                    let endpoint = format!("repos/{}/git/refs/heads/{head}", self.repo.path);
                    match self.api("DELETE", &endpoint, None).await {
                        Err(e) if e.to_string().contains("Reference does not exist") => Ok(()),
                        other => other.map(drop),
                    }
                }
            }
        })
    }
}

impl GitHub {
    /// Edits a comment by its node id: a review comment (`PRRC_…`) or a
    /// conversation comment.
    async fn edit_comment(&self, id: &str, body: &str) -> Result<(), ForgeError> {
        let m = if id.starts_with("PRRC_") {
            "mutation($id:ID!,$body:String!){updatePullRequestReviewComment(input:{pullRequestReviewCommentId:$id,body:$body}){pullRequestReviewComment{id}}}"
        } else {
            "mutation($id:ID!,$body:String!){updateIssueComment(input:{id:$id,body:$body}){issueComment{id}}}"
        };
        self.mutate(m, &[("id", id.to_owned()), ("body", body.to_owned())]).await.map(drop)
    }

    async fn react(&self, id: &str, reaction: Reaction) -> Result<(), ForgeError> {
        let m = "mutation($id:ID!,$content:ReactionContent!){addReaction(input:{subjectId:$id,content:$content}){reaction{content}}}";
        self.mutate(m, &[("id", id.to_owned()), ("content", reaction_graphql(reaction).to_owned())]).await.map(drop)
    }

    /// The message body GitHub would write for this merge, and the head
    /// commit it was read at.
    async fn merge_body(&self, number: u64, method: MergeMethod) -> Option<(String, String)> {
        let (owner, name) = self.repo.path.split_once('/')?;
        let kind = if method == MergeMethod::Squash { "SQUASH" } else { "MERGE" };
        let query = format!(
            "query($owner:String!,$name:String!,$number:Int!){{repository(owner:$owner,name:$name){{pullRequest(number:$number){{\
             headRefOid viewerMergeBodyText(mergeType:{kind})}}}}}}"
        );
        let mut args = vec![
            "api".to_owned(),
            "graphql".into(),
            "-f".into(),
            format!("query={query}"),
            "-F".into(),
            format!("owner={owner}"),
            "-F".into(),
            format!("name={name}"),
            "-F".into(),
            format!("number={number}"),
        ];
        if self.repo.host != "github.com" {
            args.extend(["--hostname".into(), self.repo.host.clone()]);
        }
        let out = self.run(args, None).await.ok()?;
        let v = json::parse(&out.stdout, "merge message").ok()?;
        let body = s(&v, "data/repository/pullRequest/viewerMergeBodyText");
        let head = s(&v, "data/repository/pullRequest/headRefOid");
        Some((body, head))
    }
}

/// `args` with `--add <a,b>` and `--remove <c>` when there is something to
/// add or remove (`remove` empty skips it).
fn labels_args(mut args: Vec<String>, add: &[String], remove: &[String], add_flag: &str, remove_flag: &str) -> Vec<String> {
    let list = |items: &[String]| items.iter().map(|i| i.trim()).filter(|i| !i.is_empty()).collect::<Vec<_>>().join(",");
    if !list(add).is_empty() {
        args.extend([add_flag.to_owned(), list(add)]);
    }
    if !remove_flag.is_empty() && !list(remove).is_empty() {
        args.extend([remove_flag.to_owned(), list(remove)]);
    }
    args
}

/// The first web address in a CLI's output.
pub(crate) fn first_url(text: &str) -> Option<String> {
    text.split_whitespace().find(|w| w.starts_with("https://") || w.starts_with("http://")).map(str::to_owned)
}

/// The REST body of a review: verdict, summary and line comments.
pub(crate) fn review_json(review: &ReviewSubmission) -> String {
    use super::json::quote;
    let event = match review.event {
        ReviewEvent::Comment => "COMMENT",
        ReviewEvent::Approve => "APPROVE",
        ReviewEvent::RequestChanges => "REQUEST_CHANGES",
    };
    let comments: Vec<String> = review
        .comments
        .iter()
        .map(|c| {
            let side = if c.old_side { "LEFT" } else { "RIGHT" };
            let start = match c.start_line.filter(|s| *s < c.line) {
                Some(start) => format!(r#","start_line":{start},"start_side":"{side}""#),
                None => String::new(),
            };
            format!(r#"{{"path":{},"line":{},"side":"{side}"{start},"body":{}}}"#, quote(&c.path), c.line, quote(&c.body))
        })
        .collect();
    let commit = if review.head_sha.is_empty() { String::new() } else { format!(r#""commit_id":{},"#, quote(&review.head_sha)) };
    format!(r#"{{{commit}"event":"{event}","body":{},"comments":[{}]}}"#, quote(&review.body), comments.join(","))
}

/// The Actions run id in `…/actions/runs/<run>/job/<job>`.
pub(crate) fn actions_run(url: &str) -> Option<String> {
    let mut parts = url.split('/');
    while let Some(part) = parts.next() {
        if part == "runs"
            && let Some(id) = parts.next()
            && !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
        {
            return Some(id.to_owned());
        }
    }
    None
}

impl IssueTracker for GitHub {
    fn kind(&self) -> TrackerKind {
        TrackerKind::GitHub
    }

    fn issues(&self, query: &IssueQuery) -> BoxFuture<'_, Vec<Issue>> {
        let query = query.clone();
        Box::pin(async move {
            let limit = super::limit_or_page(query.limit).to_string();
            let mut args = self.args(&["issue", "list", "--limit", &limit, "--json", ISSUE_FIELDS]);
            args.extend(issue_filter_args(&query));
            let v = self.json(args, "issues").await?;
            Ok(json::items(&v).iter().map(parse_issue).collect())
        })
    }

    fn create(&self, issue: NewIssue) -> BoxFuture<'_, (String, String)> {
        Box::pin(async move {
            let mut args = self.args(&["issue", "create", "--title", &issue.title, "--body-file", "-"]);
            for label in &issue.labels {
                args.extend(["--label".into(), label.trim().to_owned()]);
            }
            for person in &issue.assignees {
                args.extend(["--assignee".into(), person.trim().to_owned()]);
            }
            let out = self.run(args, Some(issue.body.as_bytes())).await?;
            let url = first_url(&out.stdout_text()).ok_or_else(|| ForgeError::Parse("gh didn’t print the new issue’s address.".into()))?;
            let number = url.rsplit('/').next().unwrap_or_default().to_owned();
            Ok((format!("#{number}"), url))
        })
    }

    fn edit(&self, key: &str, edit: IssueEdit) -> BoxFuture<'_, ()> {
        let n = key.trim_start_matches('#').to_owned();
        Box::pin(async move {
            let args = match edit {
                IssueEdit::Comment { body } => {
                    return self.run(self.args(&["issue", "comment", &n, "--body-file", "-"]), Some(body.as_bytes())).await.map(drop);
                }
                IssueEdit::Describe { title, body } => {
                    let args = self.args(&["issue", "edit", &n, "--title", title.trim(), "--body-file", "-"]);
                    return self.run(args, Some(body.as_bytes())).await.map(drop);
                }
                IssueEdit::Close => self.args(&["issue", "close", &n]),
                IssueEdit::Reopen => self.args(&["issue", "reopen", &n]),
                IssueEdit::Labels { add, remove } => {
                    labels_args(self.args(&["issue", "edit", &n]), &add, &remove, "--add-label", "--remove-label")
                }
                IssueEdit::Assignees { add, remove } => {
                    labels_args(self.args(&["issue", "edit", &n]), &add, &remove, "--add-assignee", "--remove-assignee")
                }
                IssueEdit::React { reaction } => {
                    let body = format!(r#"{{"content":"{}"}}"#, reaction.github());
                    let endpoint = format!("repos/{}/issues/{n}/reactions", self.repo.path);
                    return self.api("POST", &endpoint, Some(body.as_bytes())).await.map(drop);
                }
                IssueEdit::EditComment { id, body } => return self.edit_comment(&id, &body).await,
                IssueEdit::ReactComment { id, reaction } => return self.react(&id, reaction).await,
                IssueEdit::Transition { .. } | IssueEdit::InternalNote { .. } => {
                    return Err(ForgeError::NotConfigured("GitHub issues are open or closed; close or reopen it instead.".into()));
                }
            };
            self.run(args, None).await.map(drop)
        })
    }

    fn issue(&self, key: &str) -> BoxFuture<'_, IssueDetail> {
        let n = key.trim_start_matches('#').to_owned();
        Box::pin(async move {
            let fields = format!("{ISSUE_FIELDS},body,comments,reactionGroups");
            let detail = self.json(self.args(&["issue", "view", &n, "--json", &fields]), "issue");
            let endpoint = format!("repos/{}/issues/{n}/timeline?per_page=100", self.repo.path);
            let timeline = self.api("GET", &endpoint, None);
            let (detail, timeline) = tokio::join!(detail, timeline);
            let mut detail = parse_issue_detail(&detail?);
            // The timeline is an extra: the issue shows without it.
            if let Ok(out) = timeline
                && let Ok(v) = json::parse(&out.stdout, "timeline")
            {
                let (events, linked) = parse_timeline(&v);
                detail.events = events;
                detail.linked = linked;
            }
            Ok(detail)
        })
    }
}

// ── Parsing ──────────────────────────────────────────────────────────────

/// Turns a failed `gh` run into a typed error with the fix.
/// An upload to `host` (`https://host/user-attachments/assets/…`, or the
/// older `https://host/owner/name/assets/…`): the only addresses the
/// sign-in is sent to.
fn is_upload(url: &str, host: &str) -> bool {
    let Some(path) = url.strip_prefix("https://").and_then(|rest| rest.strip_prefix(host)).and_then(|rest| rest.strip_prefix('/')) else {
        return false;
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let parts: Vec<&str> = path.split('/').collect();
    matches!(parts.as_slice(), ["user-attachments", "assets", id] if !id.is_empty())
        || matches!(parts.as_slice(), [_, _, "assets", id] if !id.is_empty())
}

pub(crate) fn classify(message: &str, host: &str) -> ForgeError {
    let lower = message.to_ascii_lowercase();
    if lower.contains("gh auth login")
        || lower.contains("not logged in")
        || lower.contains("authentication required")
        || lower.contains("http 401")
        || lower.contains("bad credentials")
    {
        return ForgeError::SignedOut { program: "gh".into(), fix: format!("gh auth login --hostname {host}") };
    }
    if lower.contains("rate limit") || lower.contains("http 429") || lower.contains("abuse detection") {
        return ForgeError::RateLimited { host: host.to_owned(), reset_ms: 0 };
    }
    if lower.contains("could not resolve to")
        || lower.contains("no pull requests found")
        || lower.contains("http 404")
        || lower.contains("not found")
    {
        return ForgeError::NotFound(message.trim().to_owned());
    }
    if lower.contains("could not resolve host") || lower.contains("connection refused") || lower.contains("no such host") {
        return ForgeError::Offline(message.trim().to_owned());
    }
    ForgeError::Failed(message.trim().to_owned())
}

/// Reads `gh auth status`: signed in when it reports an account for the
/// host, whatever else it says about other accounts.
pub(crate) fn parse_auth(text: &str, host: &str) -> ForgeAuth {
    // (account, active) per "Logged in to <host>" line; newer gh lists every
    // account with an "Active account" line under it.
    let mut accounts: Vec<(String, bool)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.split("Logged in to ").nth(1) {
            let (h, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            if h == host {
                let name = rest.strip_prefix("account ").or_else(|| rest.strip_prefix("as ")).and_then(|r| r.split_whitespace().next());
                accounts.push((name.unwrap_or_default().to_owned(), false));
            }
        } else if line.contains("Active account: true")
            && let Some(last) = accounts.last_mut()
        {
            last.1 = true;
        }
    }
    let account = accounts.iter().find(|(_, active)| *active).or(accounts.first()).map(|(name, _)| name.clone());
    match account {
        Some(account) => ForgeAuth::Ready { account },
        None => ForgeAuth::SignedOut { program: "gh".into(), fix: format!("gh auth login --hostname {host}") },
    }
}

/// Every account `gh auth status` lists for `host`, the active one first.
pub(crate) fn parse_accounts(text: &str, host: &str) -> Vec<String> {
    let mut accounts: Vec<(String, bool)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.split("Logged in to ").nth(1) {
            let (h, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            if h == host
                && let Some(name) = rest.strip_prefix("account ").or_else(|| rest.strip_prefix("as ")).and_then(|r| r.split_whitespace().next())
            {
                accounts.push((name.trim_end_matches(',').to_owned(), false));
            }
        } else if line.contains("Active account: true")
            && let Some(last) = accounts.last_mut()
        {
            last.1 = true;
        }
    }
    accounts.sort_by_key(|(_, active)| !active);
    let mut seen = std::collections::HashSet::new();
    accounts.into_iter().map(|(a, _)| a).filter(|a| seen.insert(a.clone())).collect()
}

/// `gh issue list` flags for a query's state, labels, people and text.
pub(crate) fn issue_filter_args(query: &IssueQuery) -> Vec<String> {
    let mut args = Vec::new();
    let state = match query.state {
        IssueStateFilter::Open => "open",
        IssueStateFilter::Closed => "closed",
        IssueStateFilter::All => "all",
    };
    // A search with no state chosen looks everywhere, as before.
    let state = if !query.text.is_empty() && query.state == IssueStateFilter::Open && query.labels.is_empty() && query.assignee.is_empty() {
        "all"
    } else {
        state
    };
    args.extend(["--state".to_owned(), state.to_owned()]);
    for label in &query.labels {
        args.extend(["--label".to_owned(), label.clone()]);
    }
    if !query.assignee.is_empty() {
        args.extend(["--assignee".to_owned(), query.assignee.clone()]);
    }
    if !query.author.is_empty() {
        args.extend(["--author".to_owned(), query.author.clone()]);
    }
    if !query.text.is_empty() {
        args.extend(["--search".to_owned(), query.text.clone()]);
    }
    args
}

pub(crate) fn reaction_graphql(reaction: Reaction) -> &'static str {
    match reaction {
        Reaction::ThumbsUp => "THUMBS_UP",
        Reaction::ThumbsDown => "THUMBS_DOWN",
        Reaction::Laugh => "LAUGH",
        Reaction::Hooray => "HOORAY",
        Reaction::Confused => "CONFUSED",
        Reaction::Heart => "HEART",
        Reaction::Rocket => "ROCKET",
        Reaction::Eyes => "EYES",
    }
}

/// `reactionGroups` from gh's JSON or GraphQL.
pub(crate) fn parse_reactions(groups: &[Value]) -> Vec<ReactionCount> {
    groups
        .iter()
        .filter_map(|g| {
            let reaction = Reaction::ALL.into_iter().find(|r| reaction_graphql(*r) == s(g, "content"))?;
            let count = u(g, "users/totalCount") as u32;
            (count > 0).then(|| ReactionCount { reaction, count, mine: b(g, "viewerHasReacted") })
        })
        .collect()
}

/// Review threads, the merge queue and required checks from
/// [`DETAIL_QUERY`].
pub(crate) fn apply_detail_extras(detail: &mut PullRequestDetail, v: &Value) {
    let pr = "data/repository/pullRequest";
    detail.queued = b(v, &format!("{pr}/isInMergeQueue"));
    detail.threads = arr(v, &format!("{pr}/reviewThreads/nodes"))
        .iter()
        .map(|t| {
            let line = u(t, "line") as u32;
            let comments: Vec<Comment> = arr(t, "comments/nodes")
                .iter()
                .map(|c| Comment {
                    author: s(c, "author/login"),
                    body: s(c, "body"),
                    created_ms: time(c, "createdAt"),
                    path: Some(s(t, "path")),
                    line: Some(line),
                    id: s(c, "id"),
                    reactions: parse_reactions(arr(c, "reactionGroups")),
                    editable: b(c, "viewerDidAuthor"),
                    internal: false,
                    anchor: String::new(),
                })
                .collect();
            ReviewThread {
                id: s(t, "id"),
                path: s(t, "path"),
                line: if line > 0 { line } else { u(t, "originalLine") as u32 },
                old_side: s(t, "diffSide") == "LEFT",
                resolved: b(t, "isResolved"),
                outdated: b(t, "isOutdated"),
                comments,
            }
        })
        .collect();
    let contexts = arr(v, &format!("{pr}/commits/nodes")).first().map(|n| arr(n, "commit/statusCheckRollup/contexts/nodes")).unwrap_or(&[]);
    for c in contexts {
        if !b(c, "isRequired") {
            continue;
        }
        let name = if s(c, "__typename") == "StatusContext" { s(c, "context") } else { s(c, "name") };
        for check in detail.checks.iter_mut().filter(|k| k.name == name) {
            check.required = true;
        }
    }
}

/// Events and linked pull requests from an issue's REST timeline.
pub(crate) fn parse_timeline(v: &Value) -> (Vec<IssueEvent>, Vec<LinkedPullRequest>) {
    let mut events = Vec::new();
    let mut linked: Vec<LinkedPullRequest> = Vec::new();
    for e in json::items(v) {
        let actor = s(e, "actor/login");
        let at_ms = time(e, "created_at");
        let (kind, subject) = match s(e, "event").as_str() {
            "labeled" => (IssueEventKind::Labeled, s(e, "label/name")),
            "unlabeled" => (IssueEventKind::Unlabeled, s(e, "label/name")),
            "assigned" => (IssueEventKind::Assigned, s(e, "assignee/login")),
            "unassigned" => (IssueEventKind::Unassigned, s(e, "assignee/login")),
            "renamed" => (IssueEventKind::Renamed, s(e, "rename/to")),
            "referenced" => (IssueEventKind::Referenced, s(e, "commit_id").chars().take(7).collect()),
            "closed" => (IssueEventKind::Closed, String::new()),
            "reopened" => (IssueEventKind::Reopened, String::new()),
            "cross-referenced" | "connected" => {
                let source = json::at(e, "source/issue");
                if let Some(pr) = source.filter(|i| json::at(i, "pull_request").is_some()) {
                    let number = u(pr, "number");
                    if !linked.iter().any(|l| l.number == number) {
                        let state = match (s(pr, "state").as_str(), json::at(pr, "pull_request/merged_at").is_some()) {
                            (_, true) => PrState::Merged,
                            ("closed", _) => PrState::Closed,
                            _ if b(pr, "draft") => PrState::Draft,
                            _ => PrState::Open,
                        };
                        linked.push(LinkedPullRequest {
                            number,
                            title: s(pr, "title"),
                            url: s(pr, "html_url"),
                            state,
                            closes: s(e, "event") == "connected",
                        });
                    }
                }
                continue;
            }
            _ => continue,
        };
        events.push(IssueEvent { kind, actor, subject, at_ms });
    }
    (events, linked)
}

pub(crate) fn parse_pr(v: &Value) -> PullRequest {
    let state = match s(v, "state").as_str() {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ if b(v, "isDraft") => PrState::Draft,
        _ => PrState::Open,
    };
    let review = match s(v, "reviewDecision").as_str() {
        "APPROVED" => ReviewDecision::Approved,
        "CHANGES_REQUESTED" => ReviewDecision::ChangesRequested,
        "REVIEW_REQUIRED" => ReviewDecision::ReviewRequired,
        _ => ReviewDecision::None,
    };
    let (_, checks) = parse_checks(arr(v, "statusCheckRollup"));
    PullRequest {
        number: u(v, "number"),
        title: s(v, "title"),
        author: s(v, "author/login"),
        state,
        head: s(v, "headRefName"),
        base: s(v, "baseRefName"),
        url: s(v, "url"),
        created_ms: time(v, "createdAt"),
        updated_ms: time(v, "updatedAt"),
        checks,
        review,
        additions: u(v, "additions") as u32,
        deletions: u(v, "deletions") as u32,
        labels: arr(v, "labels").iter().map(|l| s(l, "name")).filter(|n| !n.is_empty()).collect(),
        cross_repo: b(v, "isCrossRepository"),
        requested: arr(v, "reviewRequests")
            .iter()
            .map(|r| {
                let login = s(r, "login");
                if login.is_empty() { s(r, "slug") } else { login }
            })
            .filter(|n| !n.is_empty())
            .collect(),
        assignees: arr(v, "assignees").iter().map(|a| s(a, "login")).filter(|n| !n.is_empty()).collect(),
        mergeable: merge_state(v, state),
    }
}

/// GitHub's gateway gave up on the request (502, 503 or 504): the query
/// was too heavy for it, not wrong.
fn gateway_failed(err: &ForgeError) -> bool {
    let ForgeError::Failed(message) = err else { return false };
    let lower = message.to_ascii_lowercase();
    ["http 502", "http 503", "http 504", "bad gateway", "gateway timeout"].iter().any(|m| lower.contains(m))
}

/// Puts checks and mergeability read on their own onto a list read without
/// them, by number.
fn fill_checks(prs: &mut [PullRequest], heavy: &[Value]) {
    for v in heavy {
        let number = u(v, "number");
        if let Some(pr) = prs.iter_mut().find(|p| p.number == number) {
            pr.checks = parse_checks(arr(v, "statusCheckRollup")).1;
            pr.mergeable = merge_state(v, pr.state);
        }
    }
}

/// Mergeability from `mergeable` and `mergeStateStatus`.
fn merge_state(v: &Value, state: PrState) -> Mergeability {
    match (s(v, "mergeable").as_str(), s(v, "mergeStateStatus").as_str()) {
        _ if state == PrState::Draft => Mergeability::Draft,
        ("CONFLICTING", _) | (_, "DIRTY") => Mergeability::Conflicting,
        (_, "CLEAN" | "HAS_HOOKS") => Mergeability::Clean,
        (_, "UNSTABLE") => Mergeability::Unstable,
        (_, "BEHIND") => Mergeability::Behind,
        (_, "BLOCKED") => Mergeability::Blocked,
        (_, "DRAFT") => Mergeability::Draft,
        _ => Mergeability::Unknown,
    }
}

/// Check runs and commit statuses, failures first.
pub(crate) fn parse_checks(rollup: &[Value]) -> (Vec<Check>, ChecksSummary) {
    let mut checks: Vec<Check> = rollup
        .iter()
        .map(|c| {
            let status_context = s(c, "__typename") == "StatusContext";
            let state = if status_context {
                match s(c, "state").as_str() {
                    "SUCCESS" => CheckState::Passed,
                    "FAILURE" | "ERROR" => CheckState::Failed,
                    "PENDING" | "EXPECTED" => CheckState::Running,
                    _ => CheckState::Neutral,
                }
            } else {
                match (s(c, "status").as_str(), s(c, "conclusion").as_str()) {
                    ("COMPLETED", "SUCCESS") => CheckState::Passed,
                    ("COMPLETED", "FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE") => CheckState::Failed,
                    ("COMPLETED", "CANCELLED") => CheckState::Cancelled,
                    ("COMPLETED", "SKIPPED") => CheckState::Skipped,
                    ("COMPLETED", _) => CheckState::Neutral,
                    ("IN_PROGRESS", _) => CheckState::Running,
                    _ => CheckState::Queued,
                }
            };
            let url = if status_context { s(c, "targetUrl") } else { s(c, "detailsUrl") };
            Check {
                name: if status_context { s(c, "context") } else { s(c, "name") },
                group: s(c, "workflowName"),
                state,
                started_ms: time(c, "startedAt"),
                finished_ms: time(c, "completedAt"),
                job: if status_context { String::new() } else { actions_job(&url) },
                url,
                required: false,
            }
        })
        .collect();
    // A re-run or a second trigger reports the same check again; the latest
    // run is the one that counts, as on the host.
    checks.sort_by_key(|c| std::cmp::Reverse(c.started_ms.max(c.finished_ms)));
    let mut seen = std::collections::HashSet::new();
    checks.retain(|c| seen.insert((c.group.clone(), c.name.clone())));
    checks.sort_by_key(|c| (check_rank(c.state), c.group.clone(), c.name.clone()));
    let mut summary = ChecksSummary::default();
    for c in &checks {
        summary.add(c.state);
    }
    (checks, summary)
}

pub(crate) fn check_rank(state: CheckState) -> u8 {
    match state {
        CheckState::Failed => 0,
        CheckState::Running => 1,
        CheckState::Queued => 2,
        CheckState::Cancelled => 3,
        CheckState::Passed => 4,
        CheckState::Neutral => 5,
        CheckState::Skipped => 6,
    }
}

/// The Actions job id in `…/actions/runs/<run>/job/<job>`.
pub(crate) fn actions_job(url: &str) -> String {
    let mut parts = url.split('/');
    while let Some(part) = parts.next() {
        if part == "job"
            && let Some(id) = parts.next()
            && !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
        {
            return id.to_owned();
        }
    }
    String::new()
}

pub(crate) fn parse_merge_methods(v: &Value) -> Vec<MergeMethod> {
    let mut methods = Vec::new();
    if b(v, "squashMergeAllowed") {
        methods.push(MergeMethod::Squash);
    }
    if b(v, "mergeCommitAllowed") {
        methods.push(MergeMethod::Merge);
    }
    if b(v, "rebaseMergeAllowed") {
        methods.push(MergeMethod::Rebase);
    }
    methods
}

fn merge_method(name: &str) -> Option<MergeMethod> {
    match name {
        "MERGE" => Some(MergeMethod::Merge),
        "SQUASH" => Some(MergeMethod::Squash),
        "REBASE" => Some(MergeMethod::Rebase),
        _ => None,
    }
}

pub(crate) fn parse_pr_detail(v: &Value, merge_methods: Vec<MergeMethod>) -> PullRequestDetail {
    let pr = parse_pr(v);
    let (checks, _) = parse_checks(arr(v, "statusCheckRollup"));
    let mergeable = merge_state(v, pr.state);
    let reviews = arr(v, "reviews")
        .iter()
        .map(|r| Review {
            author: s(r, "author/login"),
            state: match s(r, "state").as_str() {
                "APPROVED" => ReviewState::Approved,
                "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
                "DISMISSED" => ReviewState::Dismissed,
                "PENDING" => ReviewState::Pending,
                _ => ReviewState::Commented,
            },
            body: s(r, "body"),
            submitted_ms: time(r, "submittedAt"),
        })
        .collect();
    PullRequestDetail {
        body: s(v, "body"),
        head_sha: s(v, "headRefOid"),
        mergeable,
        merge_methods,
        auto_merge: json::at(v, "autoMergeRequest").map(|a| merge_method(&s(a, "mergeMethod")).unwrap_or_default()),
        checks,
        reviews,
        comments: parse_comments(arr(v, "comments")),
        changed_files: u(v, "changedFiles") as u32,
        maintainer_can_modify: b(v, "maintainerCanModify"),
        reactions: parse_reactions(arr(v, "reactionGroups")),
        commits: arr(v, "commits")
            .iter()
            .map(|c| PrCommit {
                sha: s(c, "oid"),
                title: s(c, "messageHeadline"),
                author: arr(c, "authors").first().map(|a| {
                    let login = s(a, "login");
                    if login.is_empty() { s(a, "name") } else { login }
                }).unwrap_or_default(),
                committed_ms: time(c, "committedDate"),
            })
            .collect(),
        pr,
        ..Default::default()
    }
}

fn parse_comments(items: &[Value]) -> Vec<Comment> {
    let mut comments: Vec<Comment> = items
        .iter()
        .map(|c| Comment {
            author: s(c, "author/login"),
            body: s(c, "body"),
            created_ms: time(c, "createdAt"),
            path: None,
            line: None,
            id: s(c, "id"),
            reactions: parse_reactions(arr(c, "reactionGroups")),
            editable: b(c, "viewerDidAuthor"),
            internal: false,
            anchor: super::links::fragment(&s(c, "url")),
        })
        .collect();
    comments.sort_by_key(|c| c.created_ms);
    comments
}

pub(crate) fn parse_issue(v: &Value) -> Issue {
    let number = u(v, "number");
    Issue {
        tracker: TrackerKind::GitHub,
        key: format!("#{number}"),
        title: s(v, "title"),
        state: if s(v, "state") == "CLOSED" { IssueState::Closed } else { IssueState::Open },
        status: if s(v, "state") == "CLOSED" { "Closed".into() } else { "Open".into() },
        author: s(v, "author/login"),
        assignee: arr(v, "assignees").first().map(|a| s(a, "login")).filter(|a| !a.is_empty()),
        labels: arr(v, "labels").iter().map(|l| s(l, "name")).filter(|n| !n.is_empty()).collect(),
        url: s(v, "url"),
        updated_ms: time(v, "updatedAt"),
        comments: arr(v, "comments").len() as u32,
        branch: None,
    }
}

pub(crate) fn parse_issue_detail(v: &Value) -> IssueDetail {
    IssueDetail {
        issue: parse_issue(v),
        body: s(v, "body"),
        comments: parse_comments(arr(v, "comments")),
        reactions: parse_reactions(arr(v, "reactionGroups")),
        assignees: arr(v, "assignees").iter().map(|a| s(a, "login")).filter(|n| !n.is_empty()).collect(),
        events: Vec::new(),
        linked: Vec::new(),
        more_comments: false,
        transitions: Vec::new(),
        service_desk: false,
    }
}

/// A device sign-in under way: the code to show, and the process that
/// finishes it.
pub(crate) struct DeviceStart {
    pub code: DeviceSignIn,
    pub done: tokio::task::JoinHandle<bool>,
}

/// Runs `gh auth login --web` without a terminal: gh prints a one-time
/// code and the address to enter it at, then waits (up to 15 minutes)
/// for the browser.
pub(crate) async fn device_sign_in(gh: &std::path::Path, host: &str) -> Result<DeviceStart, ForgeError> {
    use tokio::io::AsyncBufReadExt as _;
    let mut cmd = tokio::process::Command::new(gh);
    cmd.args(["auth", "login", "--hostname", host, "--web", "--git-protocol", "https", "--skip-ssh-key"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_BROWSER", if cfg!(windows) { "rem" } else { "true" })
        .env("BROWSER", if cfg!(windows) { "rem" } else { "true" })
        .env("NO_COLOR", "1")
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| ForgeError::Failed(format!("Couldn’t start gh: {e}")))?;
    let stderr = child.stderr.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let mut lines = tokio::io::BufReader::new(stderr).lines();
    let mut out_lines = tokio::io::BufReader::new(stdout).lines();
    let mut seen = String::new();
    let read = async {
        loop {
            let line = tokio::select! {
                l = lines.next_line() => l,
                l = out_lines.next_line() => l,
            };
            let Ok(Some(line)) = line else { return None };
            seen.push_str(&line);
            seen.push('\n');
            if let Some(code) = device_code(&line) {
                return Some(code);
            }
        }
    };
    let code = tokio::time::timeout(Duration::from_secs(30), read).await.ok().flatten();
    let Some(code) = code else {
        let _ = child.kill().await;
        let message = seen.trim().to_owned();
        return Err(ForgeError::Failed(if message.is_empty() { "gh didn’t print a sign-in code.".into() } else { message }));
    };
    let url = format!("https://{host}/login/device");
    let done = tokio::spawn(async move {
        // Keep reading so gh never blocks on a full pipe.
        let drain = async {
            while let Ok(Some(_)) = lines.next_line().await {}
        };
        let drain_out = async {
            while let Ok(Some(_)) = out_lines.next_line().await {}
        };
        let wait = async { tokio::join!(drain, drain_out, child.wait()).2 };
        matches!(tokio::time::timeout(Duration::from_secs(15 * 60), wait).await, Ok(Ok(status)) if status.success())
    });
    Ok(DeviceStart { code: DeviceSignIn { code, url }, done })
}

/// The one-time code in gh's "First copy your one-time code: ABCD-1234".
pub(crate) fn device_code(line: &str) -> Option<String> {
    let (_, rest) = line.split_once("one-time code:")?;
    let code = rest.split_whitespace().next()?.to_owned();
    (code.len() >= 8 && code.contains('-')).then_some(code)
}

/// `gh run view --log-failed` prints `job<TAB>step<TAB>timestamp text`.
/// Keeps the text, drops log-group markers and timestamps.
pub(crate) fn clean_actions_log(raw: &str) -> String {
    let raw = cli::strip_ansi(raw);
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let text = strip_stamp(line.splitn(3, '\t').nth(2).unwrap_or(line));
        if text.starts_with("##[group]") || text.starts_with("##[endgroup]") {
            continue;
        }
        match text.strip_prefix("##[error]") {
            Some(error) => {
                out.push_str("error: ");
                out.push_str(error);
            }
            None => out.push_str(text),
        }
        out.push('\n');
    }
    out
}

fn strip_stamp(text: &str) -> &str {
    let text = text.trim_start_matches('\u{feff}');
    if text.len() > 28 && text.as_bytes()[4] == b'-' && text.as_bytes()[10] == b'T' {
        text.split_once(' ').map(|(_, rest)| rest).unwrap_or("")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/forge/{name}", env!("CARGO_MANIFEST_DIR"));
        json::parse(&std::fs::read(path).unwrap(), name).unwrap()
    }

    #[test]
    fn a_gateway_that_gives_up_is_told_apart_from_other_failures() {
        assert!(gateway_failed(&classify("HTTP 502: 502 Bad Gateway (https://api.github.com/graphql)", "github.com")));
        assert!(gateway_failed(&classify("HTTP 504: 504 Gateway Timeout (https://api.github.com/graphql)", "github.com")));
        assert!(!gateway_failed(&classify("HTTP 401: Bad credentials", "github.com")));
        assert!(!gateway_failed(&classify("GraphQL: Could not resolve to a Repository", "github.com")));
        assert!(!gateway_failed(&ForgeError::Failed("some other failure".into())));
    }

    #[test]
    fn checks_read_on_their_own_land_on_the_matching_pull_requests() {
        let light = json::parse(
            br#"[{"number":7,"state":"OPEN","title":"a"},{"number":8,"state":"OPEN","isDraft":true,"title":"b"},{"number":9,"state":"OPEN","title":"c"}]"#,
            "light",
        )
        .unwrap();
        let mut prs: Vec<PullRequest> = json::items(&light).iter().map(parse_pr).collect();
        let heavy = json::parse(
            br#"[{"number":8,"mergeStateStatus":"CLEAN","statusCheckRollup":[]},
                {"number":7,"mergeStateStatus":"DIRTY","statusCheckRollup":[
                  {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE"},
                  {"__typename":"CheckRun","name":"lint","status":"COMPLETED","conclusion":"SUCCESS"}]}]"#,
            "heavy",
        )
        .unwrap();
        fill_checks(&mut prs, json::items(&heavy));
        assert_eq!(prs[0].mergeable, Mergeability::Conflicting);
        assert_eq!((prs[0].checks.failed, prs[0].checks.passed), (1, 1));
        // A draft stays a draft whatever GitHub says of its merge state.
        assert_eq!(prs[1].mergeable, Mergeability::Draft);
        // Older than the checked few: listed, with nothing known.
        assert_eq!(prs[2].mergeable, Mergeability::Unknown);
        assert_eq!(prs[2].checks, ChecksSummary::default());
    }

    #[test]
    fn only_the_host_s_own_uploads_get_the_sign_in() {
        let id = "1b2c3d4e-0000-4000-8000-000000000000";
        assert!(is_upload(&format!("https://github.com/user-attachments/assets/{id}"), "github.com"));
        assert!(!is_upload(&format!("https://github.com/acme/app/assets/12/{id}"), "github.com"));
        assert!(is_upload("https://github.com/acme/app/assets/42", "github.com"));
        assert!(is_upload(&format!("https://ghe.example.com/user-attachments/assets/{id}?x=1"), "ghe.example.com"));
        // Another host, a look-alike, plain HTTP, a page of the repository.
        assert!(!is_upload(&format!("https://github.com.evil.example/user-attachments/assets/{id}"), "github.com"));
        assert!(!is_upload(&format!("https://evil.example/user-attachments/assets/{id}"), "github.com"));
        assert!(!is_upload(&format!("http://github.com/user-attachments/assets/{id}"), "github.com"));
        assert!(!is_upload("https://github.com/acme/app/pull/3", "github.com"));
        assert!(!is_upload("https://cdn.example.com/demo.mp4", "github.com"));
    }

    #[test]
    fn a_recorded_pr_list_parses() {
        let v = fixture("gh_pr_list.json");
        let prs: Vec<PullRequest> = json::items(&v).iter().map(parse_pr).collect();
        assert_eq!(prs.len(), 3);
        let first = &prs[0];
        assert!(first.number > 0 && !first.title.is_empty() && !first.author.is_empty());
        assert!(first.url.starts_with("https://github.com/cli/cli/pull/"));
        assert!(first.updated_ms > 1_700_000_000_000);
        assert_eq!(first.base, "trunk");
        let with_checks = prs.iter().find(|p| p.checks.total() > 0).expect("a PR with checks");
        assert_eq!(with_checks.checks.overall(), Some(CheckState::Passed));
    }

    #[test]
    fn a_recorded_pr_detail_parses() {
        let v = fixture("gh_pr_view.json");
        let d = parse_pr_detail(&v, vec![MergeMethod::Squash, MergeMethod::Merge]);
        assert_eq!(d.pr.number, 15108);
        assert_eq!(d.mergeable, Mergeability::Conflicting);
        assert_eq!(d.head_sha.len(), 40);
        assert_eq!(d.checks.len(), 18);
        assert!(d.checks.iter().all(|c| !c.name.is_empty()));
        let job = d.checks.iter().find(|c| !c.job.is_empty()).expect("an Actions job");
        assert!(job.url.ends_with(&job.job));
        assert!(job.finished_ms >= job.started_ms && job.started_ms > 0);
        assert_eq!(d.reviews.len(), 2);
        assert!(d.reviews.iter().any(|r| r.state == ReviewState::Approved));
        assert!(d.body.contains("expiring"));
        assert_eq!(d.auto_merge, None);
    }

    #[test]
    fn recorded_issues_parse() {
        let v = fixture("gh_issue_list.json");
        let issues: Vec<Issue> = json::items(&v).iter().map(parse_issue).collect();
        assert_eq!(issues.len(), 2);
        assert!(issues[0].key.starts_with('#'));
        assert!(issues[0].labels.contains(&"bug".to_owned()));
        let d = parse_issue_detail(&fixture("gh_issue_view.json"));
        assert!(d.body.contains("Describe the bug"));
        assert_eq!(d.issue.state, IssueState::Open);
        // Each comment keeps the fragment its address names, so a link to
        // it opens the conversation on it.
        let anchors: Vec<&str> = d.comments.iter().map(|c| c.anchor.as_str()).collect();
        assert_eq!(anchors, ["issuecomment-7112002662", "issuecomment-7155190503"]);
    }

    #[test]
    fn checks_map_every_state_and_sort_failures_first() {
        let rollup: Value = sonic_rs::from_str(
            r#"[
            {"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS","workflowName":"CI"},
            {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","workflowName":"CI",
             "detailsUrl":"https://github.com/o/r/actions/runs/11/job/22","startedAt":"2024-01-01T00:00:00Z","completedAt":"2024-01-01T00:02:05Z"},
            {"__typename":"CheckRun","name":"e2e","status":"IN_PROGRESS","conclusion":null},
            {"__typename":"CheckRun","name":"docs","status":"COMPLETED","conclusion":"SKIPPED"},
            {"__typename":"StatusContext","context":"ci/external","state":"ERROR","targetUrl":"https://ci.example/1"}
        ]"#,
        )
        .unwrap();
        let (checks, summary) = parse_checks(json::items(&rollup));
        assert_eq!(summary, ChecksSummary { passed: 1, failed: 2, pending: 1, other: 1 });
        assert_eq!(checks[0].state, CheckState::Failed);
        let test = checks.iter().find(|c| c.name == "test").unwrap();
        assert_eq!(test.job, "22");
        assert_eq!(test.finished_ms - test.started_ms, 125_000);
        assert_eq!(checks.iter().find(|c| c.name == "ci/external").unwrap().job, "");
    }

    #[test]
    fn auth_status_reports_the_active_account() {
        let text = "github.com\n  ✓ Logged in to github.com account alice (keyring)\n  - Active account: true\n\n  ✓ Logged in to github.com account bob (keyring)\n  - Active account: false\n";
        assert_eq!(parse_auth(text, "github.com"), ForgeAuth::Ready { account: "alice".into() });
        let old = "github.com\n  ✓ Logged in to github.com as carol (oauth_token)\n";
        assert_eq!(parse_auth(old, "github.com"), ForgeAuth::Ready { account: "carol".into() });
        let out = "You are not logged into any GitHub hosts. To log in, run: gh auth login\n";
        assert_eq!(
            parse_auth(out, "github.com"),
            ForgeAuth::SignedOut { program: "gh".into(), fix: "gh auth login --hostname github.com".into() }
        );
    }

    #[test]
    fn errors_are_classified_with_their_fix() {
        assert!(matches!(classify("To get started with GitHub CLI, please run:  gh auth login", "github.com"), ForgeError::SignedOut { .. }));
        assert!(matches!(
            classify("GraphQL: API rate limit exceeded for user ID 1.", "github.com"),
            ForgeError::RateLimited { .. }
        ));
        assert!(matches!(classify("GraphQL: Could not resolve to a PullRequest with the number of 9.", "github.com"), ForgeError::NotFound(_)));
        assert!(matches!(classify("something else", "github.com"), ForgeError::Failed(_)));
    }

    #[test]
    fn reviews_become_one_rest_body() {
        let review = ReviewSubmission {
            event: ReviewEvent::RequestChanges,
            body: "Two \"things\"".into(),
            comments: vec![
                ReviewDraft { path: "src/a.rs".into(), line: 12, start_line: Some(10), old_side: false, body: "Why?".into() },
                ReviewDraft { path: "b.rs".into(), line: 3, start_line: None, old_side: true, body: "gone".into() },
            ],
            head_sha: "abc".into(),
        };
        let v: Value = sonic_rs::from_str(&review_json(&review)).unwrap();
        assert_eq!(s(&v, "event"), "REQUEST_CHANGES");
        assert_eq!(s(&v, "commit_id"), "abc");
        assert_eq!(s(&v, "body"), "Two \"things\"");
        let comments = arr(&v, "comments");
        assert_eq!((u(&comments[0], "start_line"), u(&comments[0], "line"), s(&comments[0], "side").as_str()), (10, 12, "RIGHT"));
        assert_eq!(s(&comments[1], "side"), "LEFT");
        assert!(json::at(&comments[1], "start_line").is_none());
        assert_eq!(actions_run("https://github.com/o/r/actions/runs/11/job/22").as_deref(), Some("11"));
        assert_eq!(actions_run("https://ci.example/1"), None);
    }

    #[test]
    fn actions_logs_lose_their_noise() {
        let raw = "test\tRun tests\t\u{feff}2026-11-24T22:40:07.7842481Z ##[group]Run cargo test\n\
                   test\tRun tests\t2026-11-24T22:40:08.0000000Z running 3 tests\n\
                   test\tRun tests\t2026-11-24T22:40:09.0000000Z \u{1b}[31mFAILED\u{1b}[0m tests::it_works\n\
                   test\tRun tests\t2026-11-24T22:40:09.1000000Z ##[endgroup]\n\
                   test\tRun tests\t2026-11-24T22:40:10.0000000Z ##[error]Process completed with exit code 101.\n";
        assert_eq!(clean_actions_log(raw), "running 3 tests\nFAILED tests::it_works\nerror: Process completed with exit code 101.\n");
    }
}
