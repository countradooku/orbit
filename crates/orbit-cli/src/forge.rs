//! `orbit pr …`, `orbit issue …` and `orbit ship`: the engine's forge and
//! tracker commands ([`ForgeCommand`]).

use std::fmt::Write as _;

use orbit_proto::*;
use serde_json::{Map, Value, json};

use crate::conn::Conn;
use crate::error::CliError;
use crate::exec::{Ctx, Outcome};
use crate::json as records;
use crate::render::ago_or_in;
use crate::select;

fn s<'a>(args: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Value::as_str).filter(|v| !v.is_empty())
}

fn flag(args: &Map<String, Value>, name: &str) -> bool {
    args.get(name).and_then(Value::as_bool).unwrap_or(false)
}

/// Debug names as JSON words: `ChangesRequested` → `changes_requested`.
fn word(debug: impl std::fmt::Debug) -> String {
    let text = format!("{debug:?}");
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}

/// `--project`, else the project containing the current folder, else the
/// only one.
fn project(ctx: &Ctx, conn: &Conn, args: &Map<String, Value>) -> Result<ProjectId, CliError> {
    let state = conn.state();
    if let Some(sel) = s(args, "project") {
        return select::project(&state, &ctx.env, sel);
    }
    if let Some(id) = select::containing(&state, &ctx.env.cwd) {
        return Ok(id);
    }
    match state.projects.as_slice() {
        [one] => Ok(one.id),
        _ => Err(CliError::usage("Pick a project with --project (the current folder is not in one).")),
    }
}

fn number(args: &Map<String, Value>) -> Result<u64, CliError> {
    let raw = s(args, "number").unwrap_or_default();
    raw.trim_start_matches(['#', '!']).parse().map_err(|_| CliError::usage(format!("“{raw}” is not a pull request number.")))
}

async fn forge(conn: &Conn, command: ForgeCommand) -> Result<Reply, CliError> {
    conn.call(Command::Forge(command)).await
}

fn pr_json(pr: &PullRequest) -> Value {
    json!({
        "number": pr.number,
        "title": pr.title,
        "author": pr.author,
        "state": word(pr.state),
        "head": pr.head,
        "base": pr.base,
        "url": pr.url,
        "checks": {"passed": pr.checks.passed, "failed": pr.checks.failed, "pending": pr.checks.pending, "other": pr.checks.other},
        "review": word(pr.review),
        "additions": pr.additions,
        "deletions": pr.deletions,
        "labels": pr.labels,
        "updated_ms": pr.updated_ms,
    })
}

fn issue_json(issue: &Issue) -> Value {
    json!({
        "tracker": word(issue.tracker),
        "key": issue.key,
        "title": issue.title,
        "state": word(issue.state),
        "status": issue.status,
        "author": issue.author,
        "assignee": issue.assignee,
        "labels": issue.labels,
        "url": issue.url,
        "comments": issue.comments,
        "branch": issue.branch,
        "updated_ms": issue.updated_ms,
    })
}

fn tracker(name: &str) -> TrackerKind {
    match name {
        "gitlab" => TrackerKind::GitLab,
        "linear" => TrackerKind::Linear,
        "jira" => TrackerKind::Jira,
        "forgejo" => TrackerKind::Forgejo,
        "azure" => TrackerKind::AzureDevOps,
        _ => TrackerKind::GitHub,
    }
}

/// A comma list as trimmed, non-empty items.
fn list(args: &Map<String, Value>, name: &str) -> Vec<String> {
    s(args, name).unwrap_or_default().split(',').map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect()
}

/// The pull request's detail read now (for pins and thread ids).
async fn detail(conn: &Conn, project: ProjectId, number: u64) -> Result<PullRequestDetail, CliError> {
    match forge(conn, ForgeCommand::PullRequest { project, number, refresh: true }).await? {
        Reply::Forge(ForgeReply::PullRequest(detail)) => Ok(*detail),
        _ => Err(unexpected()),
    }
}

async fn edit_pr(conn: &Conn, project: ProjectId, number: u64, edit: PrEdit) -> Result<Reply, CliError> {
    forge(conn, ForgeCommand::EditPullRequest { project, number, edit }).await
}

fn comment_json(c: &Comment) -> Value {
    json!({"id": c.id, "author": c.author, "body": c.body, "path": c.path, "line": c.line, "editable": c.editable})
}

/// `--tracker`, else the project's own host (GitHub or GitLab).
async fn tracker_for(conn: &Conn, args: &Map<String, Value>, project: Option<ProjectId>) -> Result<TrackerKind, CliError> {
    if let Some(name) = s(args, "tracker") {
        return Ok(tracker(name));
    }
    let Some(project) = project else { return Ok(TrackerKind::GitHub) };
    if let Reply::Forge(ForgeReply::Info(info)) = forge(conn, ForgeCommand::Info { project }).await?
        && let Some(kind) = info.repo.as_ref().and_then(|r| TrackerKind::of_host(r.kind))
    {
        return Ok(kind);
    }
    Ok(TrackerKind::GitHub)
}

/// The thread a link command is about: `--thread`, else this one inside
/// an Orbit thread, else the latest.
fn link_thread(ctx: &Ctx, conn: &Conn, args: &Map<String, Value>) -> Result<ThreadId, CliError> {
    let selector = s(args, "thread").unwrap_or(if ctx.env.thread.is_some() { "self" } else { "latest" });
    select::thread(&conn.state(), &ctx.env, selector)
}

async fn links(conn: &Conn, command: ForgeCommand) -> Result<Vec<LinkState>, CliError> {
    match forge(conn, command).await? {
        Reply::Forge(ForgeReply::Links(states)) => Ok(states),
        _ => Err(unexpected()),
    }
}

/// The link a target names: its address, or its number (`42`, `#42`,
/// `!42`) as the key or the end of the address.
pub(crate) fn find_link<'a>(states: &'a [LinkState], target: &str) -> Option<&'a LinkState> {
    let target = target.trim();
    let number = target.trim_start_matches(['#', '!']);
    states.iter().find(|s| {
        s.link.url == target
            || (!number.is_empty()
                && number.chars().all(|c| c.is_ascii_digit())
                && (s.link.key.trim_start_matches(['#', '!']) == number || s.link.url.trim_end_matches('/').ends_with(&format!("/{number}"))))
    })
}

fn links_outcome(states: &[LinkState]) -> Outcome {
    let mut human = String::new();
    for state in states {
        let what = match (&state.pr, state.link.kind) {
            (Some(pr), _) => word(pr.state),
            (None, LinkKind::Issue) => "issue".to_owned(),
            (None, LinkKind::PullRequest) => "pull request".to_owned(),
        };
        let watched = if state.watched { ", watched" } else { "" };
        let _ = writeln!(human, "{:<6} {}  [{what}{watched}]  {}", state.link.key, state.link.title, state.link.url);
    }
    if states.is_empty() {
        human.push_str("Nothing linked.");
    }
    let value = json!({"links": states.iter().map(|s| json!({
        "kind": word(s.link.kind),
        "key": s.link.key,
        "title": s.link.title,
        "url": s.link.url,
        "manual": s.link.manual,
        "watched": s.watched,
        "pull_request": s.pr.as_ref().map(pr_json),
    })).collect::<Vec<_>>()});
    Outcome::ok(value, human.trim_end().to_owned())
}

fn unexpected() -> CliError {
    CliError::engine("Unexpected reply.")
}

fn started(conn: &Conn, id: ThreadId, what: &str) -> Outcome {
    let title = conn.state().threads.get(&id).map(|t| records::title(t).to_owned()).unwrap_or_default();
    Outcome::ok(
        json!({"thread": id.to_string()}),
        format!("{what}: {id}  {title}\nFollow it with `orbit tail {id}`."),
    )
}

pub async fn run(ctx: &Ctx, conn: &Conn, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    match path {
        ["pr", "list"] => {
            let project = project(ctx, conn, args)?;
            let filter = match s(args, "filter").unwrap_or("open") {
                "mine" => PrFilter::Mine,
                "merged" => PrFilter::Merged,
                "closed" => PrFilter::Closed,
                _ => PrFilter::Open,
            };
            let reply = forge(conn, ForgeCommand::PullRequests { project, filter, refresh: flag(args, "refresh") }).await?;
            let Reply::Forge(ForgeReply::PullRequests(list)) = reply else { return Err(unexpected()) };
            let mut human = String::new();
            for pr in &list.items {
                let c = &pr.checks;
                let checks = if c.failed > 0 {
                    format!("✕ {} failing", c.failed)
                } else if c.pending > 0 {
                    format!("● {} running", c.pending)
                } else if c.passed > 0 {
                    "✓ checks pass".to_owned()
                } else {
                    String::new()
                };
                let _ = writeln!(human, "#{:<6} {}  ({} → {}, {})  {}", pr.number, pr.title, pr.head, pr.base, pr.author, checks);
            }
            if list.items.is_empty() {
                human.push_str("No pull requests.");
            }
            if let Some(stale) = &list.stale {
                let _ = write!(human, "\n(Showing earlier results: {stale})");
            }
            let value = json!({"pull_requests": list.items.iter().map(pr_json).collect::<Vec<_>>(), "stale": list.stale});
            Ok(Outcome::ok(value, human.trim_end().to_owned()))
        }
        ["pr", "show"] => {
            let project = project(ctx, conn, args)?;
            let number = number(args)?;
            let reply = forge(conn, ForgeCommand::PullRequest { project, number, refresh: flag(args, "refresh") }).await?;
            let Reply::Forge(ForgeReply::PullRequest(detail)) = reply else { return Err(unexpected()) };
            let mut value = pr_json(&detail.pr);
            value["body"] = json!(detail.body);
            value["head_sha"] = json!(detail.head_sha);
            value["mergeable"] = json!(word(detail.mergeable));
            value["auto_merge"] = json!(detail.auto_merge.map(word));
            value["changed_files"] = json!(detail.changed_files);
            value["checks"] = json!(detail
                .checks
                .iter()
                .map(|c| json!({"name": c.name, "state": word(c.state), "url": c.url}))
                .collect::<Vec<_>>());
            value["reviews"] = json!(detail
                .reviews
                .iter()
                .map(|r| json!({"author": r.author, "state": word(r.state), "body": r.body}))
                .collect::<Vec<_>>());
            value["comments"] = json!(detail.comments.iter().map(comment_json).collect::<Vec<_>>());
            value["threads"] = json!(detail
                .threads
                .iter()
                .map(|t| json!({
                    "id": t.id,
                    "path": t.path,
                    "line": t.line,
                    "resolved": t.resolved,
                    "outdated": t.outdated,
                    "comments": t.comments.iter().map(comment_json).collect::<Vec<_>>(),
                }))
                .collect::<Vec<_>>());
            value["commits"] = json!(detail.commits.iter().map(|c| json!({"sha": c.sha, "title": c.title, "author": c.author})).collect::<Vec<_>>());
            let mut human = format!(
                "#{} {}\n{} → {} · {} · {} · +{} -{} · {}\n{}",
                detail.pr.number,
                detail.pr.title,
                detail.pr.head,
                detail.pr.base,
                word(detail.pr.state),
                word(detail.mergeable),
                detail.pr.additions,
                detail.pr.deletions,
                ago_or_in(detail.pr.updated_ms),
                detail.pr.url
            );
            for check in &detail.checks {
                let _ = write!(human, "\n  {:<10} {}", word(check.state), check.name);
            }
            for review in &detail.reviews {
                let _ = write!(human, "\n  review: {} {}", review.author, word(review.state));
            }
            if !detail.body.trim().is_empty() {
                let _ = write!(human, "\n\n{}", detail.body.trim());
            }
            Ok(Outcome::ok(value, human))
        }
        ["pr", "merge"] => {
            let project = project(ctx, conn, args)?;
            let number = number(args)?;
            let method = match s(args, "method").unwrap_or("squash") {
                "merge" => MergeMethod::Merge,
                "rebase" => MergeMethod::Rebase,
                _ => MergeMethod::Squash,
            };
            let auto = flag(args, "auto");
            // Pinned to the head read now: commits pushed since aren't merged unseen.
            let head_sha = match s(args, "head") {
                Some(head) => head.to_owned(),
                None if auto => String::new(),
                None => detail(conn, project, number).await?.head_sha,
            };
            let command = ForgeCommand::Merge { project, number, method, auto, delete_branch: flag(args, "delete-branch"), head_sha };
            forge(conn, command).await?;
            let human = if auto { format!("Auto-merge is on for #{number}.") } else { format!("Merged #{number}.") };
            Ok(Outcome::ok(json!({"number": number, "auto": auto, "method": word(method)}), human))
        }
        ["pr", "checkout"] => {
            let project = project(ctx, conn, args)?;
            let number = number(args)?;
            // The project's agent and access level, as the app starts it.
            let config = conn.state().new_thread_config(Some(project));
            let Reply::Thread(id) = forge(conn, ForgeCommand::Checkout { project, number, config }).await? else {
                return Err(unexpected());
            };
            Ok(started(conn, id, &format!("#{number} is in")))
        }
        ["pr", "fix-checks"] => {
            let project = project(ctx, conn, args)?;
            let number = number(args)?;
            let thread = match s(args, "thread") {
                Some(sel) => Some(select::thread(&conn.state(), &ctx.env, sel)?),
                None => None,
            };
            let config = conn.state().new_thread_config(Some(project));
            let Reply::Thread(id) = forge(conn, ForgeCommand::FixChecks { project, number, thread, config }).await? else {
                return Err(unexpected());
            };
            Ok(started(conn, id, "Sent the failing checks to"))
        }
        ["pr", "links"] => {
            let thread = link_thread(ctx, conn, args)?;
            let states = links(conn, ForgeCommand::Links { thread, refresh: false }).await?;
            Ok(links_outcome(&states))
        }
        ["pr", "link"] => {
            let thread = link_thread(ctx, conn, args)?;
            let target = s(args, "target").unwrap_or_default().to_owned();
            let states = links(conn, ForgeCommand::Link { thread, target: target.clone() }).await?;
            let linked = find_link(&states, &target).map(|l| l.link.key.clone()).unwrap_or(target);
            let mut outcome = links_outcome(&states);
            outcome.human = Some(format!("Linked {linked}.\n{}", outcome.human.unwrap_or_default()));
            Ok(outcome)
        }
        ["pr", "unlink"] => {
            let thread = link_thread(ctx, conn, args)?;
            let target = s(args, "target").unwrap_or_default().to_owned();
            let current = links(conn, ForgeCommand::Links { thread, refresh: false }).await?;
            let url = find_link(&current, &target).map(|l| l.link.url.clone()).ok_or_else(|| CliError::not_found(format!("{target} isn’t linked to this thread.")))?;
            let states = links(conn, ForgeCommand::Unlink { thread, url }).await?;
            let mut outcome = links_outcome(&states);
            outcome.human = Some(format!("Unlinked {target}.\n{}", outcome.human.unwrap_or_default()));
            Ok(outcome)
        }
        ["pr", "watch"] => {
            let thread = link_thread(ctx, conn, args)?;
            let target = s(args, "target").unwrap_or_default().to_owned();
            let watch = !flag(args, "off");
            // Watching needs the link; linking an already linked one is a no-op.
            let current = if watch {
                links(conn, ForgeCommand::Link { thread, target: target.clone() }).await?
            } else {
                links(conn, ForgeCommand::Links { thread, refresh: false }).await?
            };
            let link = find_link(&current, &target).ok_or_else(|| CliError::not_found(format!("{target} isn’t linked to this thread.")))?;
            let (url, key) = (link.link.url.clone(), link.link.key.clone());
            let states = links(conn, ForgeCommand::Watch { thread, url, watch }).await?;
            let mut outcome = links_outcome(&states);
            outcome.human = Some(format!("{} {key}.\n{}", if watch { "Watching" } else { "Stopped watching" }, outcome.human.unwrap_or_default()));
            Ok(outcome)
        }
        ["pr", "create"] => {
            let thread = link_thread(ctx, conn, args)?;
            let title = s(args, "title").ok_or_else(|| CliError::usage("Give the pull request a --title."))?.to_owned();
            let command = ForgeCommand::OpenPullRequest {
                thread,
                title,
                body: s(args, "body").unwrap_or_default().to_owned(),
                draft: flag(args, "draft"),
                base: s(args, "base").unwrap_or_default().to_owned(),
            };
            let Reply::Text(url) = forge(conn, command).await? else { return Err(unexpected()) };
            Ok(Outcome::ok(json!({"url": url, "draft": flag(args, "draft")}), format!("Opened {url}")))
        }
        ["pr", "edit"] => {
            let project = project(ctx, conn, args)?;
            let number = number(args)?;
            let mut done = Vec::new();
            if s(args, "title").is_some() || s(args, "body").is_some() {
                let current = detail(conn, project, number).await?;
                let title = s(args, "title").map(str::to_owned).unwrap_or(current.pr.title);
                let body = s(args, "body").map(str::to_owned).unwrap_or(current.body);
                edit_pr(conn, project, number, PrEdit::Describe { title, body }).await?;
                done.push("description");
            }
            let (add, remove) = (list(args, "add-label"), list(args, "remove-label"));
            if !add.is_empty() || !remove.is_empty() {
                edit_pr(conn, project, number, PrEdit::Labels { add, remove }).await?;
                done.push("labels");
            }
            let reviewers = list(args, "reviewer");
            if !reviewers.is_empty() {
                edit_pr(conn, project, number, PrEdit::RequestReviewers { reviewers }).await?;
                done.push("reviewers");
            }
            if let Some(state) = s(args, "state") {
                let action = match state {
                    "ready" => PrAction::MarkReady,
                    "draft" => PrAction::MarkDraft,
                    "closed" => PrAction::Close,
                    _ => PrAction::Reopen,
                };
                forge(conn, ForgeCommand::Update { project, number, action }).await?;
                done.push("state");
            }
            if done.is_empty() {
                return Err(CliError::usage("Say what to change: --title, --body, --add-label, --remove-label, --reviewer or --state."));
            }
            Ok(Outcome::ok(json!({"number": number, "changed": done}), format!("Updated #{number}: {}.", done.join(", "))))
        }
        ["pr", "reply"] => {
            let project = project(ctx, conn, args)?;
            let number = number(args)?;
            let body = s(args, "body").unwrap_or_default().to_owned();
            let thread = s(args, "thread").map(str::to_owned);
            match &thread {
                Some(thread) if !body.is_empty() => {
                    edit_pr(conn, project, number, PrEdit::Reply { thread: thread.clone(), body }).await?;
                }
                Some(_) => {}
                None => {
                    edit_pr(conn, project, number, PrEdit::Comment { body }).await?;
                }
            }
            if flag(args, "resolve") {
                let thread = thread.clone().ok_or_else(|| CliError::usage("--resolve needs the --thread to resolve."))?;
                edit_pr(conn, project, number, PrEdit::Resolve { thread, resolved: true }).await?;
            }
            Ok(Outcome::ok(json!({"number": number, "thread": thread, "resolved": flag(args, "resolve")}), format!("Answered on #{number}.")))
        }
        ["pr", "review"] => {
            let project = project(ctx, conn, args)?;
            let number = number(args)?;
            let event = match s(args, "event").unwrap_or("comment") {
                "approve" => ReviewEvent::Approve,
                "request-changes" => ReviewEvent::RequestChanges,
                _ => ReviewEvent::Comment,
            };
            let head_sha = detail(conn, project, number).await?.head_sha;
            let body = s(args, "body").unwrap_or_default().to_owned();
            forge(conn, ForgeCommand::SubmitReview { project, number, event, body, comments: Vec::new(), head_sha }).await?;
            Ok(Outcome::ok(json!({"number": number, "event": word(event)}), format!("Reviewed #{number}: {}.", event.label().to_lowercase())))
        }
        ["pr", "checks"] => {
            let project = project(ctx, conn, args)?;
            let number = number(args)?;
            let detail = detail(conn, project, number).await?;
            if let Some(name) = s(args, "log") {
                let check = detail
                    .checks
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(name) || format!("{} / {}", c.group, c.name).eq_ignore_ascii_case(name))
                    .cloned()
                    .ok_or_else(|| CliError::not_found(format!("#{number} has no check called {name}.")))?;
                let Reply::Text(log) = forge(conn, ForgeCommand::CheckLog { project, check: check.clone() }).await? else {
                    return Err(unexpected());
                };
                return Ok(Outcome::ok(json!({"check": check.name, "state": word(check.state), "log": log}), log));
            }
            let mut human = String::new();
            for c in &detail.checks {
                let _ = writeln!(human, "{:<10} {}{}", word(c.state), if c.group.is_empty() { String::new() } else { format!("{} / ", c.group) }, c.name);
            }
            if detail.checks.is_empty() {
                human.push_str("No checks.");
            }
            let value = json!({"checks": detail.checks.iter().map(|c| json!({
                "name": c.name, "group": c.group, "state": word(c.state), "url": c.url, "required": c.required, "has_log": !c.job.is_empty(),
            })).collect::<Vec<_>>()});
            Ok(Outcome::ok(value, human.trim_end().to_owned()))
        }
        ["pr", "rerun"] => {
            let project = project(ctx, conn, args)?;
            let number = number(args)?;
            forge(conn, ForgeCommand::RerunChecks { project, number, failed_only: !flag(args, "all") }).await?;
            Ok(Outcome::ok(json!({"number": number}), format!("Running #{number}’s checks again.")))
        }
        ["issue", "create"] => {
            let project = project(ctx, conn, args).ok();
            let tracker = tracker_for(conn, args, project).await?;
            let title = s(args, "title").ok_or_else(|| CliError::usage("Give the issue a --title."))?.to_owned();
            let issue = NewIssue {
                title,
                body: s(args, "body").unwrap_or_default().to_owned(),
                labels: list(args, "label"),
                assignees: list(args, "assignee"),
                team: s(args, "team").unwrap_or_default().to_owned(),
            };
            let Reply::Forge(ForgeReply::Created { key, url }) = forge(conn, ForgeCommand::CreateIssue { project, tracker, issue }).await? else {
                return Err(unexpected());
            };
            Ok(Outcome::ok(json!({"key": key, "url": url}), format!("Opened {key}: {url}")))
        }
        ["issue", "comment"] => {
            let project = project(ctx, conn, args).ok();
            let tracker = tracker_for(conn, args, project).await?;
            let key = s(args, "key").unwrap_or_default().to_owned();
            let body = s(args, "body").unwrap_or_default().to_owned();
            let edit = if flag(args, "internal") { IssueEdit::InternalNote { body } } else { IssueEdit::Comment { body } };
            forge(conn, ForgeCommand::EditIssue { project, tracker, key: key.clone(), edit }).await?;
            Ok(Outcome::ok(json!({"key": key}), format!("Commented on {key}.")))
        }
        ["issue", "state"] => {
            let project = project(ctx, conn, args).ok();
            let tracker = tracker_for(conn, args, project).await?;
            let key = s(args, "key").unwrap_or_default().to_owned();
            let edit = match (flag(args, "close"), flag(args, "reopen"), s(args, "to")) {
                (true, false, None) => IssueEdit::Close,
                (false, true, None) => IssueEdit::Reopen,
                (false, false, Some(to)) => IssueEdit::Transition { to: to.to_owned() },
                _ => return Err(CliError::usage("Give one of --close, --reopen or --to <state>.")),
            };
            forge(conn, ForgeCommand::EditIssue { project, tracker, key: key.clone(), edit }).await?;
            Ok(Outcome::ok(json!({"key": key}), format!("Moved {key}.")))
        }
        ["issue", "link"] => {
            let thread = link_thread(ctx, conn, args)?;
            let project = project(ctx, conn, args).ok();
            let tracker = tracker_for(conn, args, project).await?;
            let key = s(args, "key").unwrap_or_default().to_owned();
            // A bare key is looked up for its address.
            let target = if key.starts_with("https://") {
                key.clone()
            } else {
                match forge(conn, ForgeCommand::Issue { project, tracker, key: key.clone(), refresh: false }).await? {
                    Reply::Forge(ForgeReply::Issue(detail)) => detail.issue.url,
                    _ => return Err(unexpected()),
                }
            };
            let states = links(conn, ForgeCommand::Link { thread, target }).await?;
            let mut outcome = links_outcome(&states);
            outcome.human = Some(format!("Linked {key}.\n{}", outcome.human.unwrap_or_default()));
            Ok(outcome)
        }
        ["issue", "unlink"] => {
            let thread = link_thread(ctx, conn, args)?;
            let key = s(args, "key").unwrap_or_default().to_owned();
            let current = links(conn, ForgeCommand::Links { thread, refresh: false }).await?;
            let url = current
                .iter()
                .find(|l| l.link.kind == LinkKind::Issue && (l.link.key == key || l.link.url == key))
                .map(|l| l.link.url.clone())
                .ok_or_else(|| CliError::not_found(format!("{key} isn’t linked to this thread.")))?;
            let states = links(conn, ForgeCommand::Unlink { thread, url }).await?;
            let mut outcome = links_outcome(&states);
            outcome.human = Some(format!("Unlinked {key}.\n{}", outcome.human.unwrap_or_default()));
            Ok(outcome)
        }
        ["issue", "links"] => {
            let thread = link_thread(ctx, conn, args)?;
            let states: Vec<LinkState> =
                links(conn, ForgeCommand::Links { thread, refresh: false }).await?.into_iter().filter(|l| l.link.kind == LinkKind::Issue).collect();
            Ok(links_outcome(&states))
        }
        ["issue", "list"] => {
            let project = project(ctx, conn, args).ok();
            let tracker = tracker_for(conn, args, project).await?;
            let query = s(args, "query").unwrap_or_default().to_owned();
            let reply = forge(conn, ForgeCommand::Issues { project, tracker, query, refresh: flag(args, "refresh") }).await?;
            let Reply::Forge(ForgeReply::Issues(list)) = reply else { return Err(unexpected()) };
            let mut human = String::new();
            for issue in &list.items {
                let _ = writeln!(human, "{:<10} {}  [{}]", issue.key, issue.title, if issue.status.is_empty() { word(issue.state) } else { issue.status.clone() });
            }
            if list.items.is_empty() {
                human.push_str("No issues.");
            }
            let value = json!({"issues": list.items.iter().map(issue_json).collect::<Vec<_>>(), "stale": list.stale});
            Ok(Outcome::ok(value, human.trim_end().to_owned()))
        }
        ["issue", "show"] => {
            let project = project(ctx, conn, args).ok();
            let tracker = tracker_for(conn, args, project).await?;
            let key = s(args, "key").unwrap_or_default().to_owned();
            let reply = forge(conn, ForgeCommand::Issue { project, tracker, key, refresh: flag(args, "refresh") }).await?;
            let Reply::Forge(ForgeReply::Issue(detail)) = reply else { return Err(unexpected()) };
            let mut value = issue_json(&detail.issue);
            value["body"] = json!(detail.body);
            value["comments"] = json!(detail.comments.iter().map(|c| json!({"author": c.author, "body": c.body})).collect::<Vec<_>>());
            let human = format!("{} {}\n{}\n\n{}", detail.issue.key, detail.issue.title, detail.issue.url, detail.body.trim());
            Ok(Outcome::ok(value, human.trim_end().to_owned()))
        }
        ["issue", "start"] => {
            let project = project(ctx, conn, args)?;
            let tracker = tracker_for(conn, args, Some(project)).await?;
            let key = s(args, "key").unwrap_or_default().to_owned();
            let config = conn.state().new_thread_config(Some(project));
            let command = ForgeCommand::StartFromIssue { project, tracker, key: key.clone(), config, worktree: !flag(args, "here") };
            let Reply::Thread(id) = forge(conn, command).await? else { return Err(unexpected()) };
            Ok(started(conn, id, &format!("Started {key} in")))
        }
        ["ship"] => {
            let sel = s(args, "thread").unwrap_or("latest");
            let id = select::thread(&conn.state(), &ctx.env, sel)?;
            let reply = forge(conn, ForgeCommand::Ship { thread: id, refresh: flag(args, "refresh") }).await?;
            let Reply::Forge(ForgeReply::Ship(ship)) = reply else { return Err(unexpected()) };
            let value = json!({
                "thread": id.to_string(),
                "stage": word(ship.stage),
                "branch": ship.branch,
                "files": ship.files,
                "additions": ship.additions,
                "deletions": ship.deletions,
                "ahead": ship.ahead,
                "behind": ship.behind,
                "pull_request": ship.pr.as_ref().map(pr_json),
                "mergeable": word(ship.mergeable),
                "auto_merge": ship.auto_merge,
                "note": ship.note,
            });
            let mut human = format!(
                "{}  {}  ({} files, +{} -{}, {} ahead, {} behind)",
                word(ship.stage).replace('_', " "),
                ship.branch.as_deref().unwrap_or("-"),
                ship.files,
                ship.additions,
                ship.deletions,
                ship.ahead,
                ship.behind
            );
            if let Some(pr) = &ship.pr {
                let _ = write!(human, "\n#{} {}  {}", pr.number, pr.title, pr.url);
            }
            if let Some(note) = &ship.note {
                let _ = write!(human, "\n{note}");
            }
            Ok(Outcome::ok(value, human))
        }
        _ => Err(CliError::usage("Not a forge command.")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_link_is_found_by_number_or_address() {
        use orbit_proto::{LinkState, ThreadLink};
        let link = |key: &str, url: &str| LinkState {
            link: ThreadLink { key: key.into(), url: url.into(), ..Default::default() },
            ..Default::default()
        };
        let states = vec![link("#12", "https://github.com/acme/app/pull/12"), link("!7", "https://gitlab.com/acme/app/-/merge_requests/7")];
        assert_eq!(super::find_link(&states, "12").map(|s| s.link.key.as_str()), Some("#12"));
        assert_eq!(super::find_link(&states, "#12").map(|s| s.link.key.as_str()), Some("#12"));
        assert_eq!(super::find_link(&states, "!7").map(|s| s.link.key.as_str()), Some("!7"));
        assert_eq!(super::find_link(&states, "https://github.com/acme/app/pull/12").map(|s| s.link.key.as_str()), Some("#12"));
        assert!(super::find_link(&states, "1").is_none());
        assert!(super::find_link(&states, "").is_none());
    }

    #[test]
    fn debug_names_become_snake_case_words() {
        assert_eq!(super::word(orbit_proto::ReviewDecision::ChangesRequested), "changes_requested");
        assert_eq!(super::word(orbit_proto::MergeMethod::Squash), "squash");
    }
}
