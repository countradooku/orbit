//! Hosts and trackers in the engine: [`Command::Forge`].
//!
//! Reads (lists, details, ship state) run as deferred futures against the
//! cached [`Forge`] service, so the engine loop never waits on a network
//! call. Commands that end in a thread (check out a pull request, fix its
//! checks, start from an issue) fetch what they need first, then create or
//! pick the thread on the engine thread through [`Internal::Run`].

use std::path::{Path, PathBuf};

use crossfire::BlockingTxTrait;
use orbit_proto::*;

use super::orchestrator::{CommandResult, Deferred, Internal, Orchestrator, Outcome};
use crate::forge::{Forge, ForgeConfig, MergeRequest, OpenRequest, ReviewSubmission, guide, prompt};
use crate::git::{Git, NewWorktree};

/// The integration settings' file in the data folder.
const INTEGRATIONS_FILE: &str = super::integrations::FILE;
/// Failing checks whose logs go into one fix prompt.
const FIX_LOGS: usize = 4;

/// The forge's engine-side state.
#[derive(Default)]
pub(crate) struct ForgeState {
    pub service: Forge,
    /// Loaded on first use.
    integrations: Option<IntegrationSettings>,
    /// Git actions in progress, per thread (`engine/git_actions.rs`).
    pub git: super::git_actions::GitActivity,
    /// Watched pull requests (`engine/links.rs`).
    pub links: super::links::LinksState,
    /// Settings › Source control, loaded on first use
    /// (`engine/source_control.rs`).
    pub source_control: Option<SourceControlSettings>,
    /// The automatic fetch loop runs.
    pub fetching: bool,
    /// While a routed command is read: the folder standing for the other
    /// machine's repository, which every project resolves to.
    route: Option<PathBuf>,
}

/// A worktree for a thread on a given branch, prepared by fetching first.
struct BranchPlan {
    branch: String,
    /// What a new branch starts from.
    base: Option<String>,
    /// `git` argument lists to run in the project first (fetches).
    prepare: Vec<Vec<String>>,
    /// Set the new branch's upstream to this (`origin/feature`).
    upstream: Option<String>,
    /// The branch is checked out in the project folder itself: the thread
    /// works there, with no worktree.
    in_project: bool,
}

impl Orchestrator {
    pub(crate) fn forge(&mut self, command: ForgeCommand) -> Outcome {
        match self.forge_inner(command) {
            Ok(outcome) => outcome,
            Err(message) => Outcome::Ready(Err(message)),
        }
    }

    /// Runs a forge command for another machine against `repo`, through
    /// this machine's sign-in (pull request routing). Reads and writes on
    /// the host only: anything that needs a checkout here is refused.
    pub(crate) fn forge_on_repo(&mut self, repo: ForgeRepo, command: ForgeCommand) -> Outcome {
        let allowed = matches!(
            command,
            ForgeCommand::Info { .. }
                | ForgeCommand::PullRequests { .. }
                | ForgeCommand::ListPullRequests { .. }
                | ForgeCommand::PullRequestCounts { .. }
                | ForgeCommand::PullRequest { .. }
                | ForgeCommand::PullRequestDiff { .. }
                | ForgeCommand::CommitDiff { .. }
                | ForgeCommand::CheckLog { .. }
                | ForgeCommand::Candidates { .. }
                | ForgeCommand::Issues { .. }
                | ForgeCommand::ListIssues { .. }
                | ForgeCommand::Issue { .. }
                | ForgeCommand::IssueComments { .. }
                | ForgeCommand::Merge { .. }
                | ForgeCommand::DisableAutoMerge { .. }
                | ForgeCommand::SubmitReview { .. }
                | ForgeCommand::RerunChecks { .. }
                | ForgeCommand::Update { .. }
                | ForgeCommand::EditPullRequest { .. }
                | ForgeCommand::EditIssue { .. }
                | ForgeCommand::CreateIssue { .. }
                | ForgeCommand::MergeStack { .. }
                | ForgeCommand::RebaseStack { .. }
                | ForgeCommand::ApproveWorkflows { .. }
                | ForgeCommand::MediaAddress { .. }
        );
        if !allowed {
            return Outcome::Ready(Err("This needs the repository on this machine; it can’t be routed.".into()));
        }
        let safe = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect::<String>();
        let dir = self.store.dir().join("routed").join(safe(&repo.host)).join(safe(&repo.path));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return Outcome::Ready(Err(format!("Couldn’t prepare the routed repository: {e}")));
        }
        self.forge.service.route(&dir, repo);
        self.forge.route = Some(dir);
        let outcome = self.forge(command);
        self.forge.route = None;
        outcome
    }

    /// The forge settings for a project's tracker: its bound account and
    /// team or Jira project.
    fn tracker_config(&mut self, project: Option<ProjectId>, tracker: TrackerKind) -> ForgeConfig {
        let mut config = self.forge_config();
        if let Some(binding) = project.and_then(|p| self.integrations().binding(p, tracker)).cloned() {
            config.account = binding.account;
            config.team = binding.team;
        }
        config
    }

    fn forge_inner(&mut self, command: ForgeCommand) -> Result<Outcome, String> {
        let config = self.forge_config();
        let (service, git) = (self.forge.service.clone(), self.git.clone());
        let deferred = |future: Deferred| Ok(Outcome::Deferred(future));
        match command {
            ForgeCommand::Info { project } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    Ok(Reply::Forge(ForgeReply::Info(Box::new(service.info(&config, &git, &path).await))))
                }))
            }
            ForgeCommand::PullRequests { project, filter, refresh } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    let list = service.pull_requests(&config, &git, &path, filter, refresh).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::PullRequests(list)))
                }))
            }
            ForgeCommand::PullRequest { project, number, refresh } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    let fresh = service.pull_request(&config, &git, &path, number, refresh).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::PullRequest(Box::new(fresh.value))))
                }))
            }
            ForgeCommand::Merge { project, number, method, auto, delete_branch, head_sha } => {
                let path = self.project_path(project)?;
                let remove_credits = self.source_control().removes_credits(Some(project));
                let tx = self.internal_tx.clone();
                deferred(Box::pin(async move {
                    // The method is remembered for the repository.
                    if let Ok(at) = service.locate(&git, &path).await {
                        let repo = format!("{}/{}", at.repo.host, at.repo.path);
                        let _ = on_engine(&tx, move |o| {
                            o.remember_merge_method(&repo, method);
                            Ok(Reply::Done)
                        })
                        .await;
                    }
                    // The cached detail names the branch to delete.
                    let detail = service.pull_request(&config, &git, &path, number, false).await.ok().map(|f| f.value);
                    let request = MergeRequest {
                        number,
                        method,
                        auto,
                        delete_branch,
                        head_sha,
                        head: detail.as_ref().map(|d| d.pr.head.clone()).unwrap_or_default(),
                        cross_repo: detail.as_ref().is_none_or(|d| d.pr.cross_repo),
                        remove_credits,
                    };
                    service.merge(&config, &git, &path, request).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Done)
                }))
            }
            ForgeCommand::DisableAutoMerge { project, number } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    service.disable_auto_merge(&config, &git, &path, number).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Done)
                }))
            }
            ForgeCommand::Checkout { project, number, config: thread_config } => {
                let path = self.project_path(project)?;
                let tx = self.internal_tx.clone();
                deferred(Box::pin(async move {
                    let fresh = service.pull_request(&config, &git, &path, number, false).await.map_err(|e| e.to_string())?;
                    let pr = fresh.value.pr;
                    let plan = checkout_plan(&service, &config, &git, &path, &pr).await?;
                    let title = format!("{}{} {}", sigil(&service, &git, &path).await, pr.number, pr.title);
                    on_engine(&tx, move |o| {
                        let reply = o.thread_on_branch(project, thread_config, plan, title, None)?;
                        if let Reply::Thread(id) = reply {
                            o.link_pr_url(id, &pr.url, &pr.title);
                        }
                        Ok(reply)
                    })
                    .await
                }))
            }
            ForgeCommand::FixChecks { project, number, thread, config: thread_config } => {
                let path = self.project_path(project)?;
                let tx = self.internal_tx.clone();
                deferred(Box::pin(async move {
                    let detail = service.pull_request(&config, &git, &path, number, true).await.map_err(|e| e.to_string())?.value;
                    if !detail.checks.iter().any(|c| c.state == CheckState::Failed) {
                        return Err(format!("No checks are failing on {}{number}.", sigil(&service, &git, &path).await));
                    }
                    let logs = service.failing_logs(&config, &git, &path, &detail.checks, FIX_LOGS).await.map_err(|e| e.to_string())?;
                    let forge = service.locate(&git, &path).await.map(|l| l.repo.kind).unwrap_or(ForgeKind::GitHub);
                    let text = prompt::fix_checks_prompt(forge, &detail.pr, &logs);
                    let pr = detail.pr;
                    let plan = checkout_plan(&service, &config, &git, &path, &pr).await?;
                    let title = format!("{}{} {}", forge.review_sigil(), pr.number, pr.title);
                    on_engine(&tx, move |o| {
                        let target = thread.filter(|t| o.store.thread(*t).is_some_and(|t| !t.archived));
                        let reply = match target {
                            Some(id) => o.send(id, text, Vec::new(), false).map(|_| Reply::Thread(id)),
                            None => o.thread_on_branch(project, thread_config, plan, title, Some(text)),
                        }?;
                        if let Reply::Thread(id) = reply {
                            o.link_pr_url(id, &pr.url, &pr.title);
                        }
                        Ok(reply)
                    })
                    .await
                }))
            }
            ForgeCommand::Issues { project, tracker, query, refresh } => {
                let path = project.map(|p| self.project_path(p)).transpose()?;
                let config = self.tracker_config(project, tracker);
                deferred(Box::pin(async move {
                    let list = service
                        .issues(&config, &git, path.as_deref(), tracker, &query, refresh)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::Issues(list)))
                }))
            }
            ForgeCommand::Issue { project, tracker, key, refresh } => {
                let path = project.map(|p| self.project_path(p)).transpose()?;
                let config = self.tracker_config(project, tracker);
                deferred(Box::pin(async move {
                    let detail =
                        service.issue(&config, &git, path.as_deref(), tracker, &key, refresh).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::Issue(Box::new(detail))))
                }))
            }
            ForgeCommand::StartFromIssue { project, tracker, key, config: thread_config, worktree } => {
                let path = self.project_path(project)?;
                let config = self.tracker_config(Some(project), tracker);
                let base = self.store.project(project).and_then(|p| p.base_branch.clone());
                let tx = self.internal_tx.clone();
                deferred(Box::pin(async move {
                    let detail = service.issue(&config, &git, Some(&path), tracker, &key, false).await.map_err(|e| e.to_string())?;
                    let text = prompt::issue_prompt(&detail);
                    let title = format!("{} {}", detail.issue.key, detail.issue.title);
                    let plan = worktree.then(|| BranchPlan {
                        branch: prompt::issue_branch(&detail.issue),
                        base,
                        prepare: Vec::new(),
                        upstream: None,
                        in_project: false,
                    });
                    let link = ThreadLink {
                        kind: LinkKind::Issue,
                        url: detail.issue.url.clone(),
                        key: detail.issue.key.clone(),
                        title: detail.issue.title.clone(),
                        manual: true,
                    };
                    on_engine(&tx, move |o| {
                        let reply = match plan {
                            Some(plan) => o.thread_on_branch(project, thread_config, Some(plan), title, Some(text)),
                            None => o.new_forge_thread(project, thread_config, None, title, Some(text)),
                        }?;
                        if let Reply::Thread(id) = reply
                            && !link.url.is_empty()
                        {
                            o.add_link(id, link);
                        }
                        Ok(reply)
                    })
                    .await
                }))
            }
            ForgeCommand::Ship { thread, refresh } => {
                let t = self.store.thread(thread).ok_or("That thread no longer exists.")?;
                let Some(repo) = self.repo_of(t) else {
                    return Ok(Outcome::Ready(Ok(Reply::Forge(ForgeReply::Ship(Box::default())))));
                };
                let default = t.project.and_then(|p| self.store.project(p)).and_then(|p| p.base_branch.clone());
                let tx = self.internal_tx.clone();
                deferred(Box::pin(async move {
                    let state = ship_state(&service, &config, &git, &repo, default.as_deref(), refresh).await;
                    if let Some(pr) = state.pr.clone() {
                        let _ = on_engine(&tx, move |o| {
                            o.adopt_branch_pr(thread, &pr);
                            Ok(Reply::Done)
                        })
                        .await;
                    }
                    Ok(Reply::Forge(ForgeReply::Ship(Box::new(state))))
                }))
            }
            ForgeCommand::DraftInput { thread, pull_request } => {
                let repo = self.repo_for(thread)?;
                let t = self.store.thread(thread).ok_or("That thread no longer exists.")?;
                let default = t.project.and_then(|p| self.store.project(p)).and_then(|p| p.base_branch.clone());
                deferred(Box::pin(async move {
                    let input = if pull_request {
                        pr_input(&git, &repo, default.as_deref()).await
                    } else {
                        commit_input(&git, &repo).await
                    };
                    input.map(Reply::Text)
                }))
            }
            ForgeCommand::Integrations => Ok(Outcome::Ready(Ok(Reply::Forge(ForgeReply::Integrations(Box::new(self.integrations().clone())))))),
            ForgeCommand::SetIntegrations { settings } => Ok(Outcome::Ready(self.set_integrations(*settings))),
            command @ (ForgeCommand::Links { .. }
            | ForgeCommand::Link { .. }
            | ForgeCommand::Unlink { .. }
            | ForgeCommand::Watch { .. }
            | ForgeCommand::LinkIssue { .. }) => {
                Ok(self.links_command(command))
            }
            ForgeCommand::MediaAddress { project, url } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move { service.media_address(&config, &git, &path, &url).await.map(Reply::Text).map_err(|e| e.to_string()) }))
            }
            ForgeCommand::PullRequestDiff { project, number } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    service.pull_request_diff(&config, &git, &path, number).await.map(Reply::Diff).map_err(|e| e.to_string())
                }))
            }
            ForgeCommand::SubmitReview { project, number, event, body, comments, head_sha } => {
                let path = self.project_path(project)?;
                if body.trim().is_empty() && comments.is_empty() && event != ReviewEvent::Approve {
                    return Err("Write a comment first.".into());
                }
                deferred(Box::pin(async move {
                    let review = ReviewSubmission { event, body, comments, head_sha };
                    service.submit_review(&config, &git, &path, number, review).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Done)
                }))
            }
            ForgeCommand::CheckLog { project, check } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    service.check_log(&config, &git, &path, &check).await.map(Reply::Text).map_err(|e| e.to_string())
                }))
            }
            ForgeCommand::RerunChecks { project, number, failed_only } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    service.rerun_checks(&config, &git, &path, number, failed_only).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Done)
                }))
            }
            ForgeCommand::Update { project, number, action } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    service.update(&config, &git, &path, number, action).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Done)
                }))
            }
            ForgeCommand::SourceControl => {
                Ok(Outcome::Ready(Ok(Reply::Forge(ForgeReply::SourceControl(Box::new(self.source_control().clone()))))))
            }
            ForgeCommand::SetSourceControl { settings } => Ok(Outcome::Ready(self.set_source_control(*settings))),
            ForgeCommand::TestTextGeneration { task, settings } => deferred(self.test_text_generation(task, *settings)),
            ForgeCommand::EditPullRequest { project, number, edit } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    service.edit_pull_request(&config, &git, &path, number, edit).await.map_err(|e| e.to_string())
                }))
            }
            ForgeCommand::EditIssue { project, tracker, key, edit } => {
                let config = self.tracker_config(project, tracker);
                let path = project.map(|p| self.project_path(p)).transpose()?;
                deferred(Box::pin(async move {
                    service.edit_issue(&config, &git, path.as_deref(), tracker, &key, edit).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Done)
                }))
            }
            ForgeCommand::RescanHosts => {
                let paths: Vec<PathBuf> = self.store.projects().iter().map(|p| PathBuf::from(&p.path)).collect();
                deferred(Box::pin(async move { Ok(Reply::Forge(ForgeReply::Hosts(service.rescan(&config, &git, &paths).await))) }))
            }
            ForgeCommand::SignIn { kind, host } => deferred(Box::pin(async move {
                let code = service.sign_in(&config, kind, &host).await.map_err(|e| e.to_string())?;
                Ok(Reply::Forge(ForgeReply::SignIn(code)))
            })),
            ForgeCommand::ListPullRequests { project, filter, limit, refresh } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    let list = service.pull_request_page(&config, &git, &path, filter, limit, refresh).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::PullRequests(list)))
                }))
            }
            ForgeCommand::PullRequestCounts { project, refresh } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    let counts = service.counts(&config, &git, &path, refresh).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::Counts(counts)))
                }))
            }
            ForgeCommand::Candidates { project, kind } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    let items = service.candidates(&config, &git, &path, kind).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::Candidates(items)))
                }))
            }
            ForgeCommand::MergeStack { project, number, method } => {
                let path = self.project_path(project)?;
                let remove_credits = self.source_control().removes_credits(Some(project));
                deferred(Box::pin(async move {
                    let text = service.merge_stack(&config, &git, &path, number, method, remove_credits).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Text(text))
                }))
            }
            ForgeCommand::RebaseStack { project, number } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    let text = service.rebase_stack(&config, &git, &path, number).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Text(text))
                }))
            }
            ForgeCommand::ApproveWorkflows { project, number } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    let count = service.approve_workflows(&config, &git, &path, number).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Text(if count == 1 { "Approved 1 workflow run.".into() } else { format!("Approved {count} workflow runs.") }))
                }))
            }
            ForgeCommand::StartReviewGuide { project, number, config: thread_config } => self.start_review_guide(project, number, thread_config),
            ForgeCommand::ReviewGuide { project, number } => {
                self.project_path(project)?;
                let dir = guide::checkout_dir(self.store.dir(), project, number);
                deferred(Box::pin(async move {
                    let stops = tokio::task::spawn_blocking(move || guide::read(&dir)).await.unwrap_or_default();
                    Ok(Reply::Forge(ForgeReply::Guide(stops)))
                }))
            }
            ForgeCommand::CommitDiff { project, sha } => {
                let path = self.project_path(project)?;
                deferred(Box::pin(async move {
                    let diff = service.commit_diff(&config, &git, &path, &sha).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Diff(diff))
                }))
            }
            ForgeCommand::CreateIssue { project, tracker, issue } => {
                let config = self.tracker_config(project, tracker);
                let path = project.map(|p| self.project_path(p)).transpose()?;
                deferred(Box::pin(async move {
                    let (key, url) = service.create_issue(&config, &git, path.as_deref(), tracker, issue).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::Created { key, url }))
                }))
            }
            ForgeCommand::ListIssues { project, tracker, query, refresh } => {
                let config = self.tracker_config(project, tracker);
                let path = project.map(|p| self.project_path(p)).transpose()?;
                deferred(Box::pin(async move {
                    let list = service.issue_list(&config, &git, path.as_deref(), tracker, query, refresh).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::Issues(list)))
                }))
            }
            ForgeCommand::IssueComments { project, tracker, key, page } => {
                let config = self.tracker_config(project, tracker);
                let path = project.map(|p| self.project_path(p)).transpose()?;
                deferred(Box::pin(async move {
                    let (comments, more) =
                        service.issue_comments(&config, &git, path.as_deref(), tracker, &key, page).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::Comments { comments, more }))
                }))
            }
            ForgeCommand::Teams { tracker, account } => {
                let mut config = config;
                config.account = account;
                deferred(Box::pin(async move {
                    let teams = service.teams(&config, &git, tracker).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Forge(ForgeReply::Candidates(teams)))
                }))
            }
            ForgeCommand::TextModels { generator, settings } => deferred(Box::pin(async move {
                let models = super::textapi::list_models(&settings.text, &generator).await?;
                Ok(Reply::Forge(ForgeReply::Models(models)))
            })),
            ForgeCommand::Triage { report, config: thread_config } => self.triage(report, thread_config),
            ForgeCommand::OpenPullRequest { thread, title, body, draft, base } => {
                let repo = self.repo_for(thread)?;
                let tx = self.internal_tx.clone();
                deferred(Box::pin(async move {
                    let pushed = git.push(&repo).await.map_err(|e| e.to_string())?;
                    let request = OpenRequest { head: pushed.branch, base, title, body, draft };
                    let url = service.open_pull_request(&config, &git, &repo, request).await.map_err(|e| e.to_string())?;
                    let link = url.clone();
                    let _ = on_engine(&tx, move |o| {
                        o.link_pr_url(thread, &link, "");
                        Ok(Reply::Done)
                    })
                    .await;
                    Ok(Reply::Text(url))
                }))
            }
            ForgeCommand::UpdateMany { project, numbers, action } => {
                let path = self.project_path(project)?;
                if numbers.is_empty() {
                    return Err("Pick the pull requests first.".into());
                }
                deferred(Box::pin(async move {
                    let mut outcome = BatchOutcome { action, done: Vec::new(), failed: Vec::new() };
                    // One at a time, in order: the host sees the same calls
                    // as clicking through them, and a refusal stops nothing.
                    let mut seen = std::collections::HashSet::new();
                    for number in numbers.into_iter().filter(|n| seen.insert(*n)) {
                        match service.update(&config, &git, &path, number, action).await {
                            Ok(()) => outcome.done.push(number),
                            Err(e) => outcome.failed.push((number, e.to_string())),
                        }
                    }
                    Ok(Reply::Forge(ForgeReply::Batch(outcome)))
                }))
            }
            ForgeCommand::CheckoutHere { project, number, config: thread_config } => {
                let path = self.project_path(project)?;
                let tx = self.internal_tx.clone();
                deferred(Box::pin(async move {
                    let pr = service.pull_request(&config, &git, &path, number, false).await.map_err(|e| e.to_string())?.value.pr;
                    let branch = checkout_here(&service, &config, &git, &path, &pr).await?;
                    let title = format!("{}{} {}", sigil(&service, &git, &path).await, pr.number, pr.title);
                    let plan = BranchPlan { branch, base: None, prepare: Vec::new(), upstream: None, in_project: true };
                    let (url, pr_title) = (pr.url.clone(), pr.title.clone());
                    on_engine(&tx, move |o| {
                        let reply = o.thread_on_branch(project, thread_config, Some(plan), title, None)?;
                        if let Reply::Thread(id) = reply {
                            o.link_pr_url(id, &url, &pr_title);
                        }
                        Ok(reply)
                    })
                    .await
                }))
            }
        }
    }

    /// `Commit` with push, `Push` and `CreatePullRequest`, with the repository's
    /// cached host data dropped once the push lands.
    pub(crate) fn forge_after_push(&mut self, command: Command) -> Outcome {
        let (thread, step) = match &command {
            Command::Commit { thread, .. } => (*thread, GitStep::Commit),
            Command::Push { thread } => (*thread, GitStep::Push),
            Command::CreatePullRequest { thread, .. } => (*thread, GitStep::PullRequest),
            _ => return self.git_command(command),
        };
        let repo = self.repo_for(thread).ok();
        let service = self.forge.service.clone();
        let activity = self.track_git(thread, step);
        let tx = self.internal_tx.clone();
        match self.git_command(command) {
            Outcome::Deferred(future) => Outcome::Deferred(Box::pin(async move {
                let result = future.await;
                activity.finish(thread, &result);
                if let Some(repo) = repo {
                    service.invalidate_path(&repo);
                }
                // A pull request Orbit opened is the thread's.
                if let Ok(Reply::PullRequest { url }) = &result {
                    let url = url.clone();
                    let _ = on_engine(&tx, move |o| {
                        o.link_pr_url(thread, &url, "");
                        Ok(Reply::Done)
                    })
                    .await;
                }
                result
            })),
            Outcome::Ready(result) => {
                activity.finish(thread, &result);
                Outcome::Ready(result)
            }
        }
    }

    // ── Threads ──────────────────────────────────────────────────────────

    /// The thread already on `plan.branch` in the project, or a new one on
    /// it (in the project folder when that is where the branch is checked
    /// out, else on its own worktree). Sends `prompt` to it when given.
    fn thread_on_branch(
        &mut self,
        project: ProjectId,
        config: ThreadConfig,
        plan: Option<BranchPlan>,
        title: String,
        prompt: Option<String>,
    ) -> CommandResult {
        let existing = plan.as_ref().and_then(|plan| {
            self.store
                .threads()
                .filter(|t| t.project == Some(project) && !t.archived && t.workspace.branch.as_deref() == Some(plan.branch.as_str()))
                .max_by_key(|t| t.updated_ms)
                .map(|t| t.id)
        });
        match existing {
            Some(id) => {
                if let Some(text) = prompt {
                    self.send(id, text, Vec::new(), false)?;
                }
                Ok(Reply::Thread(id))
            }
            None => self.new_forge_thread(project, config, plan, title, prompt),
        }
    }

    fn new_forge_thread(
        &mut self,
        project: ProjectId,
        config: ThreadConfig,
        plan: Option<BranchPlan>,
        title: String,
        prompt: Option<String>,
    ) -> CommandResult {
        let record = self.store.project(project).cloned().ok_or("That project no longer exists.")?;
        let Reply::Thread(id) = self.create_thread(Some(project), config, false)? else {
            return Err("Couldn’t create the thread.".into());
        };
        let checked_out_here = plan.as_ref().is_some_and(|p| p.in_project);
        self.update_thread(id, |t| {
            t.title = title;
            if plan.is_some() && !checked_out_here {
                // Messages queue until the worktree is ready.
                t.status = ThreadStatus::Starting;
            }
            if checked_out_here {
                t.workspace.branch = plan.as_ref().map(|p| p.branch.clone());
            }
        });
        if let Some(plan) = plan.filter(|_| !checked_out_here) {
            self.spawn_branch_worktree(id, record, plan);
        }
        if let Some(text) = prompt {
            self.send(id, text, Vec::new(), false)?;
        }
        Ok(Reply::Thread(id))
    }

    fn spawn_branch_worktree(&mut self, thread: ThreadId, project: Project, plan: BranchPlan) {
        let (git, tx) = (self.git.clone(), self.internal_tx.clone());
        let extras = self.worktree_extras(project.id, thread);
        tokio::spawn(async move {
            let root = PathBuf::from(&project.path);
            for args in &plan.prepare {
                if let Err(e) = git.git(&root, args).await {
                    let message = format!("Couldn’t fetch the branch: {e}");
                    let _ = tx.send(Internal::WorktreeReady { thread, result: Err(message), setup_log: None, copied: Vec::new() });
                    return;
                }
            }
            let mut log = String::new();
            let mut on_output = |_: crate::git::OutputStream, line: &str| {
                if log.len() < 16 * 1024 {
                    log.push_str(line);
                    log.push('\n');
                }
            };
            let spec = NewWorktree {
                project_root: root.clone(),
                thread,
                branch: plan.branch.clone(),
                base: plan.base.clone(),
                path: None,
                setup: project.scripts.setup.clone(),
            };
            let mut copied = Vec::new();
            let (result, setup_log) = match git.create_worktree_with(spec, extras, &mut on_output).await {
                Ok(info) => {
                    if let Some(upstream) = &plan.upstream {
                        let _ = git.git(&info.record.path, ["branch", "--set-upstream-to", upstream.as_str()]).await;
                    }
                    let failed = info.setup.as_ref().is_some_and(|s| s.code != Some(0));
                    let setup_log = info.setup.as_ref().map(|s| s.tail.clone()).filter(|_| failed);
                    copied = info.copied.clone();
                    let workspace = Workspace {
                        branch: Some(info.record.branch.clone()),
                        worktree: Some(info.record.path.display().to_string()),
                        port_base: Some(info.record.port_base),
                    };
                    (Ok(workspace), setup_log)
                }
                Err(err) => (Err(format!("Couldn’t create the worktree: {err}")), None),
            };
            let _ = tx.send(Internal::WorktreeReady { thread, result, setup_log, copied });
        });
    }

    // ── Settings ─────────────────────────────────────────────────────────

    fn integrations(&mut self) -> &IntegrationSettings {
        if self.forge.integrations.is_none() {
            self.forge.integrations = Some(load_integrations(&self.store.dir().join(INTEGRATIONS_FILE)));
        }
        self.forge.integrations.as_ref().expect("loaded above")
    }

    fn set_integrations(&mut self, settings: IntegrationSettings) -> CommandResult {
        let settings = settings.sanitized();
        if *self.integrations() == settings {
            return Ok(Reply::Done);
        }
        save_integrations(&self.store.dir().join(INTEGRATIONS_FILE), &settings)
            .map_err(|e| format!("Couldn’t save the integration settings: {e}"))?;
        self.forge.integrations = Some(settings);
        self.forge.service.forget_trackers();
        Ok(Reply::Done)
    }

    pub(crate) fn forge_config(&mut self) -> ForgeConfig {
        let integrations = self.integrations().clone();
        let config = ForgeConfig::new(self.store.settings(), &integrations);
        self.forge.service.set_known_hosts(config.known_hosts());
        config
    }

    pub(crate) fn project_path(&self, project: ProjectId) -> Result<PathBuf, String> {
        if let Some(route) = &self.forge.route {
            return Ok(route.clone());
        }
        self.store.project(project).map(|p| PathBuf::from(&p.path)).ok_or_else(|| "That project no longer exists.".into())
    }

    /// Remembers the merge method last used in a repository.
    fn remember_merge_method(&mut self, repo: &str, method: MergeMethod) {
        let mut settings = self.source_control().clone();
        settings.remember_merge_method(repo, method);
        if settings != *self.source_control() {
            let _ = self.set_source_control(settings);
        }
    }

    /// A thread in a temporary detached checkout of a pull request's head
    /// that writes a review guide there.
    fn start_review_guide(&mut self, project: ProjectId, number: u64, thread_config: ThreadConfig) -> Result<Outcome, String> {
        let path = self.project_path(project)?;
        let dir = guide::checkout_dir(self.store.dir(), project, number);
        let config = self.forge_config();
        let (service, git, tx) = (self.forge.service.clone(), self.git.clone(), self.internal_tx.clone());
        Ok(Outcome::Deferred(Box::pin(async move {
            let detail = service.pull_request(&config, &git, &path, number, false).await.map_err(|e| e.to_string())?.value;
            let at = service.locate(&git, &path).await.map_err(|e| e.to_string())?;
            let pr_ref = service.pr_ref(&config, &at, number).await.map_err(|e| e.to_string())?;
            git.git(&at.root, ["fetch", "--quiet", at.repo.remote.as_str(), pr_ref.as_str()])
                .await
                .map_err(|e| format!("Couldn’t fetch the pull request: {e}"))?;
            // An older guide's checkout is replaced.
            let dir_text = dir.display().to_string();
            if dir.exists() {
                let _ = git.git(&at.root, ["worktree", "remove", "--force", dir_text.as_str()]).await;
                let _ = std::fs::remove_dir_all(&dir);
            }
            if let Some(parent) = dir.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("Couldn’t prepare the checkout: {e}"))?;
            }
            git.git(&at.root, ["worktree", "add", "--detach", dir_text.as_str(), "FETCH_HEAD"])
                .await
                .map_err(|e| format!("Couldn’t check the pull request out: {e}"))?;
            let text = guide::prompt(&detail, at.repo.kind.review_sigil());
            let title = format!("Review guide: {}{} {}", at.repo.kind.review_sigil(), number, detail.pr.title);
            let url = detail.pr.url.clone();
            on_engine(&tx, move |o| {
                let Reply::Thread(id) = o.create_thread(Some(project), thread_config, false)? else {
                    return Err("Couldn’t create the thread.".into());
                };
                o.update_thread(id, |t| {
                    t.title = title;
                    t.workspace.worktree = Some(dir_text);
                });
                o.link_pr_url(id, &url, "");
                o.send(id, text, Vec::new(), false)?;
                Ok(Reply::Thread(id))
            })
            .await
        })))
    }

    /// A project-less thread in a folder holding Orbit's recent logs, a
    /// triage playbook and (when it can be fetched) Orbit's source, asked to
    /// turn `report` into a bug report.
    fn triage(&mut self, report: String, thread_config: ThreadConfig) -> Result<Outcome, String> {
        if report.trim().is_empty() {
            return Err("Say what went wrong first.".into());
        }
        let dir = self.store.dir().join("triage").join(format!("{}", now_ms()));
        let logs = self.store.dir().join("logs");
        let git = self.git.clone();
        let tx = self.internal_tx.clone();
        Ok(Outcome::Deferred(Box::pin(async move {
            let setup = dir.clone();
            let has_logs = tokio::task::spawn_blocking(move || crate::forge::prompt::prepare_triage(&setup, &logs))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("Couldn’t prepare the triage folder: {e}"))?;
            // Orbit's own source, shallow; triage goes on without it offline.
            let source = dir.join("source");
            let source_text = source.display().to_string();
            // Tests point this at a local repository.
            let repo = std::env::var("ORBIT_TRIAGE_SOURCE").unwrap_or_else(|_| crate::forge::prompt::SOURCE_REPO.to_owned());
            let cloned = git
                .git(&dir, ["clone", "--quiet", "--depth", "1", repo.as_str(), source_text.as_str()])
                .await
                .is_ok();
            let text = crate::forge::prompt::triage_prompt(&report, has_logs, cloned);
            let dir_text = dir.display().to_string();
            on_engine(&tx, move |o| {
                let Reply::Thread(id) = o.create_thread(None, thread_config, false)? else {
                    return Err("Couldn’t create the thread.".into());
                };
                o.update_thread(id, |t| {
                    t.title = "Triage: bug report".into();
                    t.workspace.worktree = Some(dir_text);
                });
                o.send(id, text, Vec::new(), false)?;
                Ok(Reply::Thread(id))
            })
            .await
        })))
    }
}

/// Commands after which a repository's host data is stale.
pub(crate) fn pushes(command: &Command) -> bool {
    matches!(command, Command::Commit { push: true, .. } | Command::Push { .. } | Command::CreatePullRequest { .. })
}

/// Runs `work` on the engine thread and waits for its result.
pub(crate) async fn on_engine(
    tx: &crossfire::MTx<crossfire::mpsc::List<Internal>>,
    work: impl FnOnce(&mut Orchestrator) -> CommandResult + Send + 'static,
) -> CommandResult {
    let (reply, rx) = tokio::sync::oneshot::channel();
    let run = Internal::Run(Box::new(move |o: &mut Orchestrator| {
        let _ = reply.send(work(o));
    }));
    tx.send(run).map_err(|_| "The engine stopped.".to_owned())?;
    rx.await.unwrap_or_else(|_| Err("The engine stopped.".into()))
}

async fn sigil(service: &Forge, git: &Git, path: &Path) -> &'static str {
    service.locate(git, path).await.map(|l| l.repo.kind.review_sigil()).unwrap_or("#")
}

/// How to get a pull request's branch into a worktree: the branch itself
/// (tracking the remote) when it lives in this repository, else its head
/// ref on a local `pr/<n>` branch.
async fn checkout_plan(service: &Forge, config: &ForgeConfig, git: &Git, path: &Path, pr: &PullRequest) -> Result<Option<BranchPlan>, String> {
    let at = service.locate(git, path).await.map_err(|e| e.to_string())?;
    let remote = at.repo.remote.clone();
    if !pr.cross_repo && prompt::valid_branch(&pr.head) {
        if git.current_branch(path).await.ok().flatten().as_deref() == Some(pr.head.as_str()) {
            return Ok(Some(BranchPlan { branch: pr.head.clone(), base: None, prepare: Vec::new(), upstream: None, in_project: true }));
        }
        let tracking = format!("refs/remotes/{remote}/{}", pr.head);
        let fetch = vec![
            "fetch".into(),
            "--no-tags".into(),
            remote.clone(),
            format!("+refs/heads/{}:{tracking}", pr.head),
        ];
        let upstream = format!("{remote}/{}", pr.head);
        return Ok(Some(BranchPlan { branch: pr.head.clone(), base: Some(upstream.clone()), prepare: vec![fetch], upstream: Some(upstream), in_project: false }));
    }
    let pr_ref = service.pr_ref(config, &at, pr.number).await.map_err(|e| e.to_string())?;
    let local = format!("refs/orbit/pr/{}", pr.number);
    let fetch = vec!["fetch".into(), "--no-tags".into(), remote, format!("+{pr_ref}:{local}")];
    let prefix = if at.repo.kind == ForgeKind::GitLab { "mr" } else { "pr" };
    Ok(Some(BranchPlan { branch: format!("{prefix}/{}", pr.number), base: Some(local), prepare: vec![fetch], upstream: None, in_project: false }))
}

/// Checks a pull request's branch out in the project folder itself and
/// returns the local branch: the branch (tracking the remote) when it lives
/// in this repository, else `pr/<n>` at its head. Refused while the folder
/// has uncommitted changes, which `git switch` would carry over.
async fn checkout_here(service: &Forge, config: &ForgeConfig, git: &Git, path: &Path, pr: &PullRequest) -> Result<String, String> {
    let status = git.status(path).await.map_err(|e| e.to_string())?;
    if !status.files.is_empty() {
        return Err(format!(
            "The project folder has {} uncommitted change{}; commit or stash them first, or open the {} in a worktree.",
            status.files.len(),
            if status.files.len() == 1 { "" } else { "s" },
            if service.locate(git, path).await.is_ok_and(|l| l.repo.kind == ForgeKind::GitLab) { "merge request" } else { "pull request" },
        ));
    }
    let Some(plan) = checkout_plan(service, config, git, path, pr).await? else {
        return Err("Couldn’t tell where the branch is.".into());
    };
    if plan.in_project {
        return Ok(plan.branch);
    }
    for args in &plan.prepare {
        git.git(path, args).await.map_err(|e| format!("Couldn’t fetch the branch: {e}"))?;
    }
    let exists = git.git(path, ["rev-parse", "--verify", "-q", &format!("refs/heads/{}", plan.branch)]).await.is_ok();
    if exists {
        git.switch_branch(path, &plan.branch, false, None).await.map_err(|e| e.to_string())?;
        if let Some(upstream) = &plan.upstream {
            // Bring a stale local copy up to the pull request's head.
            let _ = git.git(path, ["merge", "--ff-only", "-q", upstream.as_str()]).await;
        }
    } else {
        git.switch_branch(path, &plan.branch, true, plan.base.as_deref()).await.map_err(|e| e.to_string())?;
        if let Some(upstream) = &plan.upstream {
            let _ = git.git(path, ["branch", "--set-upstream-to", upstream.as_str()]).await;
        }
    }
    Ok(plan.branch)
}

// ── Ship state ───────────────────────────────────────────────────────────

async fn ship_state(service: &Forge, config: &ForgeConfig, git: &Git, repo: &Path, default: Option<&str>, refresh: bool) -> ShipState {
    let Ok(status) = git.status(repo).await else {
        return ShipState { stage: ShipStage::NoRepo, ..Default::default() };
    };
    let mut state = ShipState {
        branch: status.branch.clone(),
        files: status.files.len() as u32,
        additions: status.files.iter().map(|f| f.additions).sum(),
        deletions: status.files.iter().map(|f| f.deletions).sum(),
        ahead: status.ahead,
        behind: status.behind,
        upstream: status.upstream.is_some(),
        detached: status.branch.is_none(),
        has_remote: git.git(repo, ["remote"]).await.is_ok_and(|out| !out.iter().all(u8::is_ascii_whitespace)),
        ..Default::default()
    };
    state.on_default = matches!((status.branch.as_deref(), default), (Some(b), Some(d)) if b == d);
    if status.upstream.is_none()
        && let (Some(branch), Some(default)) = (status.branch.as_deref(), default)
        && branch != default
    {
        // Never pushed: everything since the default branch is unpushed.
        let range = format!("{default}..HEAD");
        if let Ok(out) = git.git(repo, ["rev-list", "--count", range.as_str()]).await {
            state.ahead = String::from_utf8_lossy(&out).trim().parse().unwrap_or(0);
        }
    }
    match service.locate(git, repo).await {
        Ok(at) => state.forge = Some(at.repo.kind),
        Err(e) => state.note = Some(e.to_string()),
    }
    if let (Some(branch), Some(_), false) = (status.branch.as_deref(), state.forge, state.on_default) {
        match service.branch_pull_request(config, git, repo, branch, refresh).await {
            Ok(pr) => state.pr = pr,
            Err(e) => state.note = Some(e.to_string()),
        }
    }
    if let Some(pr) = state.pr.as_ref().filter(|p| p.state.is_open())
        && let Ok(fresh) = service.pull_request(config, git, repo, pr.number, refresh).await
    {
        state.mergeable = fresh.value.mergeable;
        state.auto_merge = fresh.value.auto_merge.is_some();
        state.pr = Some(fresh.value.pr);
    }
    state.stage = ship_stage(&state, status.upstream.is_some());
    state
}

/// The stage, from the most urgent next step backwards.
pub(crate) fn ship_stage(s: &ShipState, has_upstream: bool) -> ShipStage {
    if s.files > 0 {
        return ShipStage::Uncommitted;
    }
    if s.ahead > 0 {
        return ShipStage::Committed;
    }
    match &s.pr {
        Some(pr) if pr.state == PrState::Merged => ShipStage::Merged,
        Some(pr) if pr.state == PrState::Closed => ShipStage::Closed,
        Some(pr) => match pr.checks.overall() {
            Some(CheckState::Failed) => ShipStage::ChecksFailed,
            Some(CheckState::Running | CheckState::Queued) => ShipStage::ChecksRunning,
            _ if s.mergeable.can_merge() && pr.state != PrState::Draft => ShipStage::Mergeable,
            _ => ShipStage::Blocked,
        },
        None if has_upstream && !s.on_default => ShipStage::Pushed,
        None => ShipStage::Clean,
    }
}

// ── Draft inputs ─────────────────────────────────────────────────────────

async fn text(git: &Git, repo: &Path, args: &[&str]) -> String {
    git.git(repo, args).await.map(|out| String::from_utf8_lossy(&out).into_owned()).unwrap_or_default()
}

async fn commit_input(git: &Git, repo: &Path) -> Result<String, String> {
    let status = text(git, repo, &["status", "--short", "--untracked-files=all"]).await;
    if status.trim().is_empty() {
        return Err("There are no uncommitted changes to describe.".into());
    }
    let (diff, recent) =
        tokio::join!(text(git, repo, &["diff", "HEAD", "--no-ext-diff", "--no-color"]), text(git, repo, &["log", "-n", "8", "--format=%s"]));
    Ok(prompt::commit_input(&status, &diff, &recent))
}

async fn pr_input(git: &Git, repo: &Path, default: Option<&str>) -> Result<String, String> {
    let branch = git.current_branch(repo).await.ok().flatten().ok_or("Check out a branch first.")?;
    let base = default.unwrap_or("main");
    // Compare with the remote's copy of the base when there is one.
    let remote_base = format!("origin/{base}");
    let base_ref = if git.git(repo, ["rev-parse", "--verify", "--quiet", remote_base.as_str()]).await.is_ok() { remote_base } else { base.to_owned() };
    let merge_base = text(git, repo, &["merge-base", &base_ref, "HEAD"]).await.trim().to_owned();
    if merge_base.is_empty() {
        return Err(format!("This branch shares no history with {base}."));
    }
    let range = format!("{merge_base}..HEAD");
    let log = ["log", "-n", "50", "--format=- %s%n%b", &range];
    let stat = ["diff", "--stat", "--no-color", &range];
    let diff = ["diff", "--no-ext-diff", "--no-color", &range];
    let (commits, stat, diff) = tokio::join!(text(git, repo, &log), text(git, repo, &stat), text(git, repo, &diff));
    if commits.trim().is_empty() {
        return Err(format!("{branch} has no commits that aren’t on {base}."));
    }
    let template = pr_template(repo);
    Ok(prompt::pr_input(&branch, base, &commits, &stat, &diff, template.as_deref()))
}

/// The repository's pull (or merge) request template, if it has one.
fn pr_template(repo: &Path) -> Option<String> {
    const CANDIDATES: &[&str] = &[
        ".github/pull_request_template.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        "docs/pull_request_template.md",
        "pull_request_template.md",
        "PULL_REQUEST_TEMPLATE.md",
        ".gitlab/merge_request_templates/Default.md",
    ];
    let root = std::iter::successors(Some(repo), |p| p.parent()).find(|p| p.join(".git").exists())?;
    CANDIDATES.iter().find_map(|c| std::fs::read_to_string(root.join(c)).ok()).filter(|t| t.len() < 20_000)
}

// ── Integration settings file ────────────────────────────────────────────

fn load_integrations(path: &Path) -> IntegrationSettings {
    super::integrations::load(path).forge
}

/// Saves the tracker settings, keeping the bots' tokens in the same file.
fn save_integrations(path: &Path, settings: &IntegrationSettings) -> std::io::Result<()> {
    super::integrations::update(path, |i| i.forge = settings.clone()).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(state: PrState, checks: ChecksSummary) -> PullRequest {
        PullRequest { number: 1, state, checks, ..Default::default() }
    }

    #[test]
    fn the_ship_stage_names_the_next_step() {
        let mut s = ShipState { files: 2, ..Default::default() };
        assert_eq!(ship_stage(&s, true), ShipStage::Uncommitted);
        s.files = 0;
        s.ahead = 1;
        assert_eq!(ship_stage(&s, true), ShipStage::Committed);
        s.ahead = 0;
        assert_eq!(ship_stage(&s, true), ShipStage::Pushed);
        assert_eq!(ship_stage(&s, false), ShipStage::Clean);
        s.pr = Some(pr(PrState::Open, ChecksSummary { pending: 1, passed: 2, ..Default::default() }));
        assert_eq!(ship_stage(&s, true), ShipStage::ChecksRunning);
        s.pr = Some(pr(PrState::Open, ChecksSummary { failed: 1, ..Default::default() }));
        assert_eq!(ship_stage(&s, true), ShipStage::ChecksFailed);
        s.pr = Some(pr(PrState::Open, ChecksSummary { passed: 3, ..Default::default() }));
        assert_eq!(ship_stage(&s, true), ShipStage::Blocked, "mergeability unknown");
        s.mergeable = Mergeability::Clean;
        assert_eq!(ship_stage(&s, true), ShipStage::Mergeable);
        s.pr = Some(pr(PrState::Draft, ChecksSummary::default()));
        assert_eq!(ship_stage(&s, true), ShipStage::Blocked, "drafts can't merge");
        s.pr = Some(pr(PrState::Merged, ChecksSummary::default()));
        assert_eq!(ship_stage(&s, true), ShipStage::Merged);
    }

    #[test]
    fn integration_settings_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(INTEGRATIONS_FILE);
        assert_eq!(load_integrations(&path), IntegrationSettings::default());
        let settings = IntegrationSettings { linear_api_key: "lin_api_x".into(), jira_url: "https://a.atlassian.net".into(), ..Default::default() };
        save_integrations(&path, &settings).unwrap();
        assert_eq!(load_integrations(&path), settings);
        std::fs::write(&path, [9, 9, 9]).unwrap();
        assert_eq!(load_integrations(&path), IntegrationSettings::default(), "an unknown version starts empty");
    }
}
