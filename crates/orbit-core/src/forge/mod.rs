//! Git hosts and issue trackers: pull requests, checks, merges and issues.
//!
//! * **Hosts** are reached through the user's own CLI ([`github`] with `gh`,
//!   [`gitlab`] with `glab`), so Orbit never holds a hosting token. The host
//!   is detected from the project's remote ([`remote`]); Bitbucket, Azure
//!   DevOps and Gitea are detected too and plug in behind [`ForgeHost`].
//! * **Trackers** ([`IssueTracker`]) are the hosts' issues plus Linear
//!   (GraphQL) and Jira (REST) over a small HTTPS client ([`http`]).
//! * **No polling, no storms.** Results are cached per repository and query;
//!   a list is refetched only when it is older than its time to live or the
//!   client asks (window focus, Refresh) and it is more than a few seconds
//!   old. Concurrent requests for the same data share one process. A push or
//!   merge drops the repository's entries. When a host reports a rate limit,
//!   Orbit stops asking it until the limit resets and serves the last result
//!   with a note saying so (T3 Code re-fetched every PR on focus and burned
//!   its GraphQL quota, #13496).
//! * Every process is windowless and bounded by one semaphore.

mod azure;
mod bitbucket;
pub(crate) mod cli;
pub mod credits;
mod gitea;
mod github;
mod gitlab;
pub mod guide;
/// The shared HTTPS client (also used by the chat bots).
pub mod http;
mod jira;
mod json;
mod linear;
pub mod links;
pub mod prompt;
pub mod remote;
mod rest;
pub mod stack;
mod time;

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orbit_proto::*;
use tokio::sync::Semaphore;

use crate::git::Git;

pub use time::parse_ms as parse_time;

/// Host CLI processes running at once, across all repositories.
const MAX_PROCESSES: usize = 4;
/// Host CLI processes the background pull request watch may run at once.
/// They come from a pool of their own, so a watch poll (a GitLab merge
/// request read is three calls) never delays a read someone is waiting on.
const BACKGROUND_PROCESSES: usize = 2;
/// A refresh request is ignored for data younger than this, so a burst of
/// focus events costs one request.
const MIN_REFRESH: Duration = Duration::from_secs(5);
const LIST_TTL: Duration = Duration::from_secs(90);
/// Pull requests whose checks still run are refreshed sooner.
const PENDING_TTL: Duration = Duration::from_secs(20);
const DETAIL_TTL: Duration = Duration::from_secs(120);
const AUTH_TTL: Duration = Duration::from_secs(300);
const LOCATE_TTL: Duration = Duration::from_secs(300);
/// Cached results kept, oldest dropped first.
const CACHE_ENTRIES: usize = 256;
/// Pull requests or issues per page of a list.
pub const PAGE: u32 = 50;
/// The largest list Orbit asks for.
pub const MAX_LIST: u32 = 500;
/// Comments an issue shows at first; older ones come a page at a time.
pub const COMMENT_PAGE: usize = 30;
/// Back-off after a rate limit with no reset time: 1, 2, 4… up to 15 min.
const LIMIT_BACKOFF: Duration = Duration::from_secs(60);
const LIMIT_MAX: Duration = Duration::from_secs(15 * 60);

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, ForgeError>> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForgeError {
    NotInstalled { program: String, fix: String },
    SignedOut { program: String, fix: String },
    /// A tracker rejected its credentials.
    TrackerAuth { tracker: TrackerKind, fix: String },
    /// Not configured (no token, no remote on a known host).
    NotConfigured(String),
    Unsupported(ForgeKind),
    /// The host is turned off in Settings.
    Disabled { kind: ForgeKind, host: String },
    /// The host has no CLI Orbit uses, and no token is saved for it.
    NeedsToken { kind: ForgeKind, host: String },
    /// `reset_ms` is when it lifts, 0 when the host did not say.
    RateLimited { host: String, reset_ms: u64 },
    NotFound(String),
    Offline(String),
    Parse(String),
    Failed(String),
}

impl fmt::Display for ForgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ForgeError::NotInstalled { program, fix } => write!(f, "{program} isn’t installed. {fix}"),
            ForgeError::SignedOut { program, fix } => {
                write!(f, "{program} isn’t signed in to this host. Run `{fix}` in a terminal, then try again.")
            }
            ForgeError::TrackerAuth { fix, .. } => f.write_str(fix),
            ForgeError::NotConfigured(why) => f.write_str(why),
            ForgeError::Unsupported(kind) => {
                write!(f, "{} doesn’t offer this through Orbit.", kind.label())
            }
            ForgeError::Disabled { kind, host } => {
                write!(f, "{} on {host} is turned off in Settings › Source control › Hosts.", kind.label())
            }
            ForgeError::NeedsToken { kind, host } => write!(
                f,
                "Orbit needs a token for {} on {host}. Add one in Settings › Source control › Hosts.",
                kind.label()
            ),
            ForgeError::RateLimited { host, reset_ms } => {
                write!(f, "{host} rate limit reached")?;
                match wait_text(*reset_ms) {
                    Some(wait) => write!(f, "; it resets {wait}."),
                    None => f.write_str("; try again in a minute."),
                }
            }
            ForgeError::NotFound(what) => f.write_str(what),
            ForgeError::Offline(why) => f.write_str(why),
            ForgeError::Parse(why) => write!(f, "Couldn’t read the answer: {why}"),
            ForgeError::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ForgeError {}

/// `in 12 min`, from a reset time.
fn wait_text(reset_ms: u64) -> Option<String> {
    let now = now_ms();
    (reset_ms > now).then(|| {
        let minutes = (reset_ms - now).div_ceil(60_000);
        if minutes <= 1 { "in a minute".into() } else { format!("in {minutes} min") }
    })
}

/// A merge to perform.
#[derive(Clone, Debug, Default)]
pub struct MergeRequest {
    pub number: u64,
    pub method: MergeMethod,
    pub auto: bool,
    pub delete_branch: bool,
    /// Merge only if the head is still this commit; empty skips the check.
    pub head_sha: String,
    /// The source branch, for deleting it after the merge.
    pub head: String,
    pub cross_repo: bool,
    /// Drop agents' credit lines from the merge commit's message
    /// ([`credits::remove_agent_credits`]).
    pub remove_credits: bool,
}

/// A pull request to open.
#[derive(Clone, Debug, Default)]
pub struct OpenRequest {
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
    pub draft: bool,
}

/// A host or tracker that can't do something says so.
pub(crate) fn unsupported<T: Send + 'static>(kind: ForgeKind) -> BoxFuture<'static, T> {
    Box::pin(async move { Err(ForgeError::Unsupported(kind)) })
}

fn not_on_tracker<T: Send + 'static>(kind: TrackerKind, what: &str) -> BoxFuture<'static, T> {
    let why = format!("Orbit can’t {what} on {} yet.", kind.label());
    Box::pin(async move { Err(ForgeError::NotConfigured(why)) })
}

/// A git host: pull requests, checks and merges for one repository.
pub trait ForgeHost: Send + Sync {
    fn kind(&self) -> ForgeKind;
    fn auth(&self) -> BoxFuture<'_, ForgeAuth>;
    /// Up to `limit` pull requests.
    fn pull_requests(&self, filter: PrFilter, limit: u32) -> BoxFuture<'_, Vec<PullRequest>>;
    /// The pull request whose source is `branch` in this repository: an
    /// open one if any, else the most recent.
    fn pull_request_for_branch(&self, branch: &str) -> BoxFuture<'_, Option<PullRequest>>;
    fn pull_request(&self, number: u64) -> BoxFuture<'_, PullRequestDetail>;
    fn merge(&self, request: MergeRequest) -> BoxFuture<'_, ()>;
    fn disable_auto_merge(&self, number: u64) -> BoxFuture<'_, ()>;
    /// The failing part of a check's log, cleaned for reading; empty when
    /// the check has no log Orbit can read.
    fn failed_log(&self, check: &Check) -> BoxFuture<'_, String>;
    /// The ref that holds a pull request's head commit (fetchable from the
    /// base repository, forks included).
    fn pr_ref(&self, number: u64) -> String;
    /// The pull request's whole diff, as a git patch.
    fn diff(&self, number: u64) -> BoxFuture<'_, String>;
    /// Submits a review with its line comments.
    fn submit_review(&self, number: u64, review: ReviewSubmission) -> BoxFuture<'_, ()>;
    /// The end of a check's whole log, cleaned for reading.
    fn job_log(&self, check: &Check) -> BoxFuture<'_, String>;
    /// Runs `checks` again: their whole runs, or only what failed.
    fn rerun(&self, checks: Vec<Check>, failed_only: bool) -> BoxFuture<'_, ()>;
    /// Changes the pull request's state. `head` is its source branch.
    fn update(&self, number: u64, action: PrAction, head: String) -> BoxFuture<'_, ()>;
    /// Edits the pull request; a revert returns the new pull request's
    /// address.
    fn edit(&self, number: u64, edit: PrEdit) -> BoxFuture<'_, Option<String>> {
        let _ = (number, edit);
        unsupported(self.kind())
    }
    /// How many open pull requests each involvement list holds.
    fn counts(&self) -> BoxFuture<'_, Vec<(PrFilter, u32)>> {
        unsupported(self.kind())
    }
    /// People or labels a picker offers.
    fn candidates(&self, kind: CandidateKind) -> BoxFuture<'_, Vec<PickerItem>> {
        let _ = kind;
        unsupported(self.kind())
    }
    /// Approves workflow runs from a fork.
    fn approve_runs(&self, runs: Vec<String>) -> BoxFuture<'_, ()> {
        let _ = runs;
        unsupported(self.kind())
    }
    /// One commit's diff, as a git patch.
    fn commit_diff(&self, sha: &str) -> BoxFuture<'_, String> {
        let _ = sha;
        unsupported(self.kind())
    }
    /// Where an upload to this host (a video in a description) downloads
    /// from without a sign-in. Hosts whose uploads are public answer the
    /// address itself.
    fn media_address<'a>(&'a self, url: &'a str) -> BoxFuture<'a, String> {
        Box::pin(async move { Ok(url.to_owned()) })
    }
    /// Points the pull request at another base branch.
    fn retarget(&self, number: u64, base: &str) -> BoxFuture<'_, ()> {
        let _ = (number, base);
        unsupported(self.kind())
    }
    /// Every account the CLI is signed in with on this host, the one in use
    /// first.
    fn accounts(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Opens a pull request and returns its address.
    fn open(&self, request: OpenRequest) -> BoxFuture<'_, String> {
        let _ = request;
        unsupported(self.kind())
    }
}

/// A review to submit.
#[derive(Clone, Debug, Default)]
pub struct ReviewSubmission {
    pub event: ReviewEvent,
    pub body: String,
    pub comments: Vec<ReviewDraft>,
    /// The head commit the comments were written against.
    pub head_sha: String,
}

/// Bytes of a check log kept for reading.
pub(crate) const LOG_TAIL: usize = 48 * 1024;

/// The last [`LOG_TAIL`] bytes of a log, from a line start.
pub(crate) fn log_tail(log: &str) -> String {
    orbit_proto::output_tail(log, LOG_TAIL).to_owned()
}

/// Somewhere issues live.
pub trait IssueTracker: Send + Sync {
    fn kind(&self) -> TrackerKind;
    /// Assigned to the user (trackers) or open (repositories) when the
    /// query is empty; else matching it.
    fn issues(&self, query: &IssueQuery) -> BoxFuture<'_, Vec<Issue>>;
    fn issue(&self, key: &str) -> BoxFuture<'_, IssueDetail>;
    /// Changes an issue.
    fn edit(&self, key: &str, edit: IssueEdit) -> BoxFuture<'_, ()> {
        let _ = (key, edit);
        not_on_tracker(self.kind(), "change issues")
    }
    /// Opens an issue; returns its key and address.
    fn create(&self, issue: NewIssue) -> BoxFuture<'_, (String, String)> {
        let _ = issue;
        not_on_tracker(self.kind(), "open issues")
    }
    /// Teams (Linear) or projects (Jira) issues can be filed in.
    fn teams(&self) -> BoxFuture<'_, Vec<PickerItem>> {
        not_on_tracker(self.kind(), "list teams")
    }
}

/// How many results a list asks for: the default page, at most
/// [`MAX_LIST`].
pub(crate) fn limit_or_page(limit: u32) -> u32 {
    if limit == 0 { PAGE } else { limit.min(MAX_LIST) }
}

/// Programs and credentials, read from the settings for each request.
#[derive(Clone, Default)]
pub struct ForgeConfig {
    pub gh: Option<PathBuf>,
    pub glab: Option<PathBuf>,
    pub linear_api_key: String,
    /// Tests point Linear at a local server.
    pub linear_endpoint: Option<String>,
    pub jira_url: String,
    pub jira_email: String,
    pub jira_api_token: String,
    /// Per-host account, token and on/off.
    pub hosts: Vec<HostSettings>,
    pub linear_accounts: Vec<TrackerAccount>,
    pub jira_sites: Vec<TrackerAccount>,
    /// The tracker account this request uses ([`TrackerAccount::id`], empty
    /// for the first), from the project's binding.
    pub account: String,
    /// The Linear team or Jira project the project is bound to.
    pub team: String,
    /// The `az` program for Azure DevOps sign-in.
    pub az: Option<PathBuf>,
    /// Tests point the REST hosts (Forgejo, Azure DevOps, Bitbucket) at a
    /// local server.
    pub api_base: Option<String>,
}

impl fmt::Debug for ForgeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ForgeConfig").field("gh", &self.gh).field("glab", &self.glab).finish_non_exhaustive()
    }
}

impl ForgeConfig {
    pub fn new(settings: &Settings, i: &IntegrationSettings) -> Self {
        let path = |s: &str| (!s.is_empty()).then(|| PathBuf::from(s));
        Self {
            gh: path(&settings.advanced.gh_binary),
            glab: path(&i.glab_binary),
            linear_api_key: i.linear_api_key.clone(),
            linear_endpoint: None,
            jira_url: i.jira_url.clone(),
            jira_email: i.jira_email.clone(),
            jira_api_token: i.jira_api_token.clone(),
            hosts: i.hosts.clone(),
            linear_accounts: i.linear_accounts.clone(),
            jira_sites: i.jira_sites.clone(),
            account: String::new(),
            team: String::new(),
            az: None,
            api_base: None,
        }
    }

    /// The settings kept for a host.
    pub fn host_settings(&self, kind: ForgeKind, host: &str) -> Option<&HostSettings> {
        self.hosts.iter().find(|h| h.kind == kind && h.host.eq_ignore_ascii_case(host))
    }

    /// Hosts named in Settings, so a self-hosted one is recognised from its
    /// remote whatever its name.
    pub fn known_hosts(&self) -> Vec<(String, ForgeKind)> {
        self.hosts.iter().map(|h| (h.host.clone(), h.kind)).collect()
    }

    pub(crate) fn program(&self, kind: ForgeKind) -> Result<PathBuf, ForgeError> {
        let (name, explicit) = match kind {
            ForgeKind::GitHub => ("gh", self.gh.as_deref()),
            ForgeKind::GitLab => ("glab", self.glab.as_deref()),
            other => return Err(ForgeError::Unsupported(other)),
        };
        crate::provider::process::resolve_binary(name, explicit, &cli_dirs(name)).ok_or_else(|| ForgeError::NotInstalled {
            program: name.into(),
            fix: match explicit {
                Some(path) => format!("Nothing runs at {}; check the path in Settings.", path.display()),
                None => cli::install_hint(name),
            },
        })
    }
}

/// Install locations of the host CLIs that are often missing from PATH
/// (WinGet links, Homebrew, scoop), T3 Code #10942.
fn cli_dirs(name: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            dirs.push(local.join("Microsoft").join("WinGet").join("Links"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
            dirs.push(pf.join(if name == "gh" { "GitHub CLI" } else { "glab" }));
        }
        if let Some(home) = dirs::home_dir() {
            dirs.push(home.join("scoop").join("shims"));
        }
    } else {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
    }
    dirs
}

/// A project's repository on its host.
#[derive(Clone, Debug)]
pub struct Located {
    /// The working tree's top.
    pub root: PathBuf,
    pub repo: ForgeRepo,
    /// A folder standing for another machine's repository: no git here.
    pub routed: bool,
}

impl Located {
    pub fn routed(&self) -> bool {
        self.routed
    }
}

/// A cached value and how fresh it is.
#[derive(Clone, Debug)]
pub struct Fresh<T> {
    pub value: T,
    pub fetched_ms: u64,
    /// Why this is older than asked for (a rate limit, offline).
    pub stale: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Prs(PathBuf, PrFilter, u32),
    Pr(PathBuf, u64),
    BranchPr(PathBuf, String),
    Auth(PathBuf),
    Counts(PathBuf),
    Candidates(PathBuf, CandidateKind),
    /// Tracker, scope (repository root, or account/team for account
    /// trackers), query.
    Issues(TrackerKind, String, IssueQuery),
    Issue(TrackerKind, String, String),
}

impl Key {
    fn path(&self) -> Option<&Path> {
        match self {
            Key::Prs(p, ..) | Key::Pr(p, _) | Key::BranchPr(p, _) | Key::Auth(p) | Key::Counts(p) | Key::Candidates(p, _) => Some(p),
            Key::Issues(_, scope, _) | Key::Issue(_, scope, _) if !scope.is_empty() => Some(Path::new(scope)),
            _ => None,
        }
    }
}

#[derive(Clone)]
enum Cached {
    Prs(Vec<PullRequest>),
    Pr(Box<PullRequestDetail>),
    BranchPr(Option<PullRequest>),
    Auth(ForgeAuth, Vec<String>),
    Counts(Vec<(PrFilter, u32)>),
    Candidates(Vec<PickerItem>),
    Issues(Vec<Issue>),
    Issue(Box<IssueDetail>),
}

struct Entry {
    value: Cached,
    at: Instant,
    fetched_ms: u64,
}

struct Limit {
    until_ms: u64,
    strikes: u32,
}

#[derive(Default)]
struct State {
    cache: HashMap<Key, Entry>,
    gates: HashMap<Key, Arc<tokio::sync::Mutex<()>>>,
    limits: HashMap<String, Limit>,
    located: HashMap<PathBuf, (Result<Located, ForgeError>, Instant)>,
    /// Hosts named in Settings, recognised from remotes whatever their name.
    known: Vec<(String, ForgeKind)>,
    /// Tokens `gh auth token --user` printed, by host and account.
    tokens: HashMap<(String, String), (String, Instant)>,
    /// Folders standing for another machine's repository (pull request
    /// routing): never re-read from git.
    routed: HashMap<PathBuf, Located>,
}

/// The forge service: caches, request coalescing and rate-limit state.
/// Cheap to clone; clones share everything.
#[derive(Clone)]
pub struct Forge {
    permits: Arc<Semaphore>,
    /// The background watch's own slots, apart from `permits`.
    background: Arc<Semaphore>,
    state: Arc<Mutex<State>>,
}

impl Default for Forge {
    fn default() -> Self {
        Self {
            permits: Arc::new(Semaphore::new(MAX_PROCESSES)),
            background: Arc::new(Semaphore::new(BACKGROUND_PROCESSES)),
            state: Arc::default(),
        }
    }
}

impl Forge {
    // ── Location and adapters ────────────────────────────────────────────

    /// Hosts named in Settings; a change forgets where repositories were.
    pub fn set_known_hosts(&self, known: Vec<(String, ForgeKind)>) {
        let mut state = self.state.lock().unwrap();
        if state.known != known {
            state.known = known;
            state.located.clear();
        }
    }

    /// Makes `dir` stand for `repo` (a repository on another machine, read
    /// through this one's sign-in).
    pub fn route(&self, dir: &Path, repo: ForgeRepo) {
        let located = Located { root: dir.to_owned(), repo, routed: true };
        self.state.lock().unwrap().routed.insert(dir.to_owned(), located);
    }

    /// The hosted repository behind `path`'s remote.
    pub async fn locate(&self, git: &Git, path: &Path) -> Result<Located, ForgeError> {
        let key = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let known = {
            let state = self.state.lock().unwrap();
            if let Some(at) = state.routed.get(&key) {
                return Ok(at.clone());
            }
            if let Some((found, at)) = state.located.get(&key)
                && at.elapsed() < LOCATE_TTL
            {
                return found.clone();
            }
            state.known.clone()
        };
        let found = locate_uncached(git, &key, &known).await;
        self.state.lock().unwrap().located.insert(key, (found.clone(), Instant::now()));
        found
    }

    async fn host(&self, config: &ForgeConfig, at: &Located) -> Result<Arc<dyn ForgeHost>, ForgeError> {
        self.host_on(config, at, false).await
    }

    /// The process slots a call takes: the background watch's own, or the
    /// shared ones.
    fn permits_for(&self, background: bool) -> Arc<Semaphore> {
        if background { self.background.clone() } else { self.permits.clone() }
    }

    async fn host_on(&self, config: &ForgeConfig, at: &Located, background: bool) -> Result<Arc<dyn ForgeHost>, ForgeError> {
        let kind = at.repo.kind;
        let settings = config.host_settings(kind, &at.repo.host).cloned().unwrap_or_default();
        if settings.disabled {
            return Err(ForgeError::Disabled { kind, host: at.repo.host.clone() });
        }
        let token = match settings.token.as_str() {
            "" => None,
            t => Some(crate::secrets::resolve_async(t).await.map_err(ForgeError::NotConfigured)?),
        };
        let (repo, root, permits) = (at.repo.clone(), at.root.clone(), self.permits_for(background));
        Ok(match kind {
            ForgeKind::GitHub => {
                let gh = config.program(kind)?;
                let env = self.github_env(&gh, &root, &repo.host, token, &settings.account).await?;
                Arc::new(github::GitHub { gh, repo, root, permits, env, account: settings.account })
            }
            ForgeKind::GitLab => {
                let glab = config.program(kind)?;
                let env = token.map(|t| vec![("GITLAB_TOKEN".to_owned(), t)]).unwrap_or_default();
                Arc::new(gitlab::GitLab { glab, repo, root, permits, env })
            }
            ForgeKind::Gitea => {
                let token = match token {
                    Some(t) => t,
                    None => gitea::cli_token(&repo.host).ok_or(ForgeError::NeedsToken { kind, host: repo.host.clone() })?,
                };
                match &config.api_base {
                    Some(base) => Arc::new(gitea::Gitea::with_base(repo, token, base.clone())),
                    None => Arc::new(gitea::Gitea::new(repo, token)),
                }
            }
            ForgeKind::AzureDevOps => {
                let token = match token {
                    Some(t) => azure::Token::Pat(t),
                    None => azure::Token::Bearer(azure::az_token(config.az.as_deref(), &self.permits).await?),
                };
                Arc::new(azure::Azure::new(repo, token).based(config.api_base.as_deref()))
            }
            ForgeKind::Bitbucket => {
                let token = token.ok_or(ForgeError::NeedsToken { kind, host: repo.host.clone() })?;
                match &config.api_base {
                    Some(base) => Arc::new(bitbucket::Bitbucket::with_base(repo, token, settings.email, base.clone())),
                    None => Arc::new(bitbucket::Bitbucket::new(repo, token, settings.email)),
                }
            }
        })
    }

    /// What `gh` runs with: a saved token, or the chosen account's token
    /// from `gh auth token --user`, as `GH_TOKEN`.
    async fn github_env(
        &self,
        gh: &Path,
        root: &Path,
        host: &str,
        token: Option<String>,
        account: &str,
    ) -> Result<Vec<(String, String)>, ForgeError> {
        let token = match (token, account) {
            (Some(token), _) => token,
            (None, "") => return Ok(Vec::new()),
            (None, account) => {
                let key = (host.to_owned(), account.to_owned());
                let cached = self.state.lock().unwrap().tokens.get(&key).filter(|(_, at)| at.elapsed() < AUTH_TTL).map(|(t, _)| t.clone());
                match cached {
                    Some(token) => token,
                    None => {
                        let args = ["auth", "token", "--hostname", host, "--user", account].map(str::to_owned).to_vec();
                        let call = cli::Call { name: "gh", program: gh, cwd: root, args, stdin: None, timeout: Duration::from_secs(20), env: &[] };
                        let out = cli::run(&self.permits, call).await?;
                        let token = out.stdout_text().trim().to_owned();
                        if !out.ok() || token.is_empty() {
                            return Err(ForgeError::SignedOut { program: "gh".into(), fix: format!("gh auth login --hostname {host}") });
                        }
                        self.state.lock().unwrap().tokens.insert(key, (token.clone(), Instant::now()));
                        token
                    }
                }
            }
        };
        Ok(vec![("GH_TOKEN".to_owned(), token.clone()), ("GH_ENTERPRISE_TOKEN".to_owned(), token)])
    }

    /// An account tracker (Linear, Jira); hosts' own issues come from
    /// [`Forge::host_tracker`].
    fn tracker(&self, config: &ForgeConfig, kind: TrackerKind) -> Result<Arc<dyn IssueTracker>, ForgeError> {
        match kind {
            TrackerKind::GitHub | TrackerKind::GitLab | TrackerKind::Forgejo | TrackerKind::AzureDevOps => {
                Err(ForgeError::NotConfigured(format!("{} issues are read through the project’s host.", kind.label())))
            }
            TrackerKind::Linear => {
                let key = if config.account.is_empty() {
                    config.linear_api_key.clone()
                } else {
                    config.linear_accounts.iter().find(|a| a.id == config.account).map(|a| a.token.clone()).unwrap_or_default()
                };
                if key.is_empty() {
                    return Err(ForgeError::NotConfigured(
                        "Add a Linear API key in Settings › Integrations to see your Linear issues.".into(),
                    ));
                }
                let mut linear = linear::Linear::new(key);
                linear.team = config.team.clone();
                if let Some(endpoint) = &config.linear_endpoint {
                    linear.endpoint = endpoint.clone();
                }
                Ok(Arc::new(linear))
            }
            TrackerKind::Jira => {
                let (url, email, token) = if config.account.is_empty() {
                    (config.jira_url.clone(), config.jira_email.clone(), config.jira_api_token.clone())
                } else {
                    let site = config.jira_sites.iter().find(|a| a.id == config.account).cloned().unwrap_or_default();
                    (site.url, site.email, site.token)
                };
                if url.is_empty() || token.is_empty() {
                    return Err(ForgeError::NotConfigured(
                        "Add your Jira site and API token in Settings › Integrations to see your Jira issues.".into(),
                    ));
                }
                Ok(Arc::new(jira::Jira { site: url.trim_end_matches('/').to_owned(), email, token, project: config.team.clone() }))
            }
        }
    }

    /// The issue tracker of a repository's host (its own issues).
    async fn host_tracker(&self, config: &ForgeConfig, at: &Located) -> Result<Arc<dyn IssueTracker>, ForgeError> {
        let host = self.host(config, at).await?;
        let (repo, root, permits) = (at.repo.clone(), at.root.clone(), self.permits.clone());
        Ok(match at.repo.kind {
            ForgeKind::GitHub => {
                let settings = config.host_settings(ForgeKind::GitHub, &repo.host).cloned().unwrap_or_default();
                let token = match settings.token.as_str() {
                    "" => None,
                    t => Some(crate::secrets::resolve_async(t).await.map_err(ForgeError::NotConfigured)?),
                };
                let gh = config.program(ForgeKind::GitHub)?;
                let env = self.github_env(&gh, &root, &repo.host, token, &settings.account).await?;
                Arc::new(github::GitHub { gh, repo, root, permits, env, account: settings.account })
            }
            ForgeKind::GitLab => {
                let settings = config.host_settings(ForgeKind::GitLab, &repo.host).cloned().unwrap_or_default();
                let env = match settings.token.as_str() {
                    "" => Vec::new(),
                    t => vec![("GITLAB_TOKEN".to_owned(), crate::secrets::resolve_async(t).await.map_err(ForgeError::NotConfigured)?)],
                };
                Arc::new(gitlab::GitLab { glab: config.program(ForgeKind::GitLab)?, repo, root, permits, env })
            }
            ForgeKind::Gitea => {
                let _ = host;
                let settings = config.host_settings(ForgeKind::Gitea, &repo.host).cloned().unwrap_or_default();
                let token = match settings.token.as_str() {
                    "" => gitea::cli_token(&repo.host).ok_or(ForgeError::NeedsToken { kind: ForgeKind::Gitea, host: repo.host.clone() })?,
                    t => crate::secrets::resolve_async(t).await.map_err(ForgeError::NotConfigured)?,
                };
                match &config.api_base {
                    Some(base) => Arc::new(gitea::Gitea::with_base(repo, token, base.clone())),
                    None => Arc::new(gitea::Gitea::new(repo, token)),
                }
            }
            ForgeKind::AzureDevOps => {
                let settings = config.host_settings(ForgeKind::AzureDevOps, &repo.host).cloned().unwrap_or_default();
                let token = match settings.token.as_str() {
                    "" => azure::Token::Bearer(azure::az_token(config.az.as_deref(), &self.permits).await?),
                    t => azure::Token::Pat(crate::secrets::resolve_async(t).await.map_err(ForgeError::NotConfigured)?),
                };
                Arc::new(azure::Azure::new(repo, token).based(config.api_base.as_deref()))
            }
            ForgeKind::Bitbucket => {
                return Err(ForgeError::NotConfigured("Bitbucket issues are off for most repositories; Orbit lists pull requests only.".into()));
            }
        })
    }

    // ── Reads ────────────────────────────────────────────────────────────

    /// The host, repository and sign-in state of a project.
    pub async fn info(&self, config: &ForgeConfig, git: &Git, path: &Path) -> ForgeInfo {
        let branch = git.current_branch(path).await.ok().flatten();
        let at = match self.locate(git, path).await {
            Ok(at) => at,
            Err(_) => return ForgeInfo { repo: None, auth: ForgeAuth::Unsupported, branch },
        };
        let (auth, _) = self.auth(config, &at).await;
        ForgeInfo { repo: Some(at.repo), auth, branch }
    }

    /// The sign-in state of a repository's host and every account found.
    async fn auth(&self, config: &ForgeConfig, at: &Located) -> (ForgeAuth, Vec<String>) {
        match self.host(config, at).await {
            Err(ForgeError::NotInstalled { program, fix }) => (ForgeAuth::NotInstalled { program, fix }, Vec::new()),
            Err(ForgeError::SignedOut { program, fix }) => (ForgeAuth::SignedOut { program, fix }, Vec::new()),
            Err(ForgeError::Disabled { .. }) => (ForgeAuth::Disabled, Vec::new()),
            Err(ForgeError::NeedsToken { .. }) => (ForgeAuth::NeedsToken, Vec::new()),
            Err(_) => (ForgeAuth::Unsupported, Vec::new()),
            Ok(host) => {
                let key = Key::Auth(at.root.clone());
                let fetch = async {
                    let auth = host.auth().await?;
                    let accounts = host.accounts().await.unwrap_or_default();
                    Ok(Cached::Auth(auth, accounts))
                };
                match self.cached(key, AUTH_TTL, false, "", fetch).await {
                    Ok(Fresh { value: Cached::Auth(auth, accounts), .. }) => (auth, accounts),
                    Ok(_) => (ForgeAuth::Unsupported, Vec::new()),
                    Err(ForgeError::NotInstalled { program, fix }) => (ForgeAuth::NotInstalled { program, fix }, Vec::new()),
                    Err(ForgeError::SignedOut { program, fix }) => (ForgeAuth::SignedOut { program, fix }, Vec::new()),
                    Err(_) => (ForgeAuth::Ready { account: String::new() }, Vec::new()),
                }
            }
        }
    }

    pub async fn pull_requests(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: &Path,
        filter: PrFilter,
        refresh: bool,
    ) -> Result<PullRequestList, ForgeError> {
        self.pull_request_page(config, git, path, filter, 0, refresh).await
    }

    /// Up to `limit` pull requests (0 is one page).
    pub async fn pull_request_page(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: &Path,
        filter: PrFilter,
        limit: u32,
        refresh: bool,
    ) -> Result<PullRequestList, ForgeError> {
        let limit = limit_or_page(limit);
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let key = Key::Prs(at.root.clone(), filter, limit);
        // A list with running checks goes stale sooner.
        let ttl = match self.peek(&key) {
            Some(Cached::Prs(prs)) if prs.iter().any(|p| p.checks.pending > 0) => PENDING_TTL,
            _ => LIST_TTL,
        };
        let fetch = async { host.pull_requests(filter, limit).await.map(Cached::Prs) };
        let fresh = self.cached(key, ttl, refresh, &at.repo.host, fetch).await?;
        let Cached::Prs(items) = fresh.value else { unreachable!("key and value kinds match") };
        let more = items.len() as u32 >= limit && limit < MAX_LIST;
        Ok(PullRequestList { items, fetched_ms: fresh.fetched_ms, stale: fresh.stale, more })
    }

    /// Open pull requests per involvement list.
    pub async fn counts(&self, config: &ForgeConfig, git: &Git, path: &Path, refresh: bool) -> Result<Vec<(PrFilter, u32)>, ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let fetch = async { host.counts().await.map(Cached::Counts) };
        let fresh = self.cached(Key::Counts(at.root.clone()), LIST_TTL, refresh, &at.repo.host, fetch).await?;
        let Cached::Counts(counts) = fresh.value else { unreachable!("key and value kinds match") };
        Ok(counts)
    }

    /// People or labels for a picker; kept for the detail's lifetime.
    pub async fn candidates(&self, config: &ForgeConfig, git: &Git, path: &Path, kind: CandidateKind) -> Result<Vec<PickerItem>, ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let fetch = async { host.candidates(kind).await.map(Cached::Candidates) };
        let fresh = self.cached(Key::Candidates(at.root.clone(), kind), DETAIL_TTL, false, &at.repo.host, fetch).await?;
        let Cached::Candidates(items) = fresh.value else { unreachable!("key and value kinds match") };
        Ok(items)
    }

    pub async fn pull_request(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: &Path,
        number: u64,
        refresh: bool,
    ) -> Result<Fresh<PullRequestDetail>, ForgeError> {
        self.pull_request_on(config, git, path, number, refresh, false).await
    }

    async fn pull_request_on(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: &Path,
        number: u64,
        refresh: bool,
        background: bool,
    ) -> Result<Fresh<PullRequestDetail>, ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host_on(config, &at, background).await?;
        let key = Key::Pr(at.root.clone(), number);
        let ttl = match self.peek(&key) {
            Some(Cached::Pr(d)) if d.pr.state.is_open() && (d.pr.checks.pending > 0 || d.mergeable == Mergeability::Unknown) => {
                PENDING_TTL
            }
            _ => DETAIL_TTL,
        };
        let fetch = async { host.pull_request(number).await.map(|d| Cached::Pr(Box::new(d))) };
        let fresh = self.cached(key, ttl, refresh, &at.repo.host, fetch).await?;
        let Cached::Pr(detail) = fresh.value else { unreachable!("key and value kinds match") };
        Ok(Fresh { value: *detail, fetched_ms: fresh.fetched_ms, stale: fresh.stale })
    }

    /// A pull request read from the host now, whatever is cached (the
    /// pull request watch, which spaces its reads itself). Rate limits
    /// still apply. Its host calls take the background slots, so they
    /// never hold up a read someone is waiting on.
    pub async fn pull_request_fresh(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64) -> Result<PullRequestDetail, ForgeError> {
        let at = self.locate(git, path).await?;
        self.state.lock().unwrap().cache.remove(&Key::Pr(at.root.clone(), number));
        let fresh = self.pull_request_on(config, git, path, number, true, true).await?;
        match fresh.stale {
            // Served from before because the host refused: not news.
            Some(why) => Err(ForgeError::Offline(why)),
            None => Ok(fresh.value),
        }
    }

    /// The pull request for a branch, for the ship state.
    pub async fn branch_pull_request(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: &Path,
        branch: &str,
        refresh: bool,
    ) -> Result<Option<PullRequest>, ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let key = Key::BranchPr(at.root.clone(), branch.to_owned());
        let fetch = async { host.pull_request_for_branch(branch).await.map(Cached::BranchPr) };
        let fresh = self.cached(key, LIST_TTL, refresh, &at.repo.host, fetch).await?;
        let Cached::BranchPr(pr) = fresh.value else { unreachable!("key and value kinds match") };
        Ok(pr)
    }

    pub async fn issues(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: Option<&Path>,
        kind: TrackerKind,
        query: &str,
        refresh: bool,
    ) -> Result<IssueList, ForgeError> {
        let query = IssueQuery { text: query.to_owned(), ..Default::default() };
        self.issue_list(config, git, path, kind, query, refresh).await
    }

    /// Issues matching `query`, up to its limit.
    pub async fn issue_list(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: Option<&Path>,
        kind: TrackerKind,
        mut query: IssueQuery,
        refresh: bool,
    ) -> Result<IssueList, ForgeError> {
        query.text = query.text.trim().to_owned();
        query.limit = limit_or_page(query.limit);
        let (tracker, scope, host) = self.tracker_for(config, git, path, kind).await?;
        let limit = query.limit;
        let key = Key::Issues(kind, scope, query.clone());
        let fetch = async { tracker.issues(&query).await.map(Cached::Issues) };
        let fresh = self.cached(key, LIST_TTL, refresh, &host, fetch).await?;
        let Cached::Issues(items) = fresh.value else { unreachable!("key and value kinds match") };
        let more = items.len() as u32 >= limit && limit < MAX_LIST;
        Ok(IssueList { items, fetched_ms: fresh.fetched_ms, stale: fresh.stale, more })
    }

    /// An issue with its newest [`COMMENT_PAGE`] comments.
    pub async fn issue(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: Option<&Path>,
        kind: TrackerKind,
        key: &str,
        refresh: bool,
    ) -> Result<IssueDetail, ForgeError> {
        let mut detail = self.issue_whole(config, git, path, kind, key, refresh).await?;
        let total = detail.comments.len();
        if total > COMMENT_PAGE {
            detail.comments.drain(..total - COMMENT_PAGE);
            detail.more_comments = true;
        }
        Ok(detail)
    }

    /// Page `page` (1 is the page before the newest) of an issue's
    /// comments, and whether older ones remain.
    pub async fn issue_comments(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: Option<&Path>,
        kind: TrackerKind,
        key: &str,
        page: u32,
    ) -> Result<(Vec<Comment>, bool), ForgeError> {
        let detail = self.issue_whole(config, git, path, kind, key, false).await?;
        Ok(comment_page(detail.comments, page))
    }

    async fn issue_whole(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: Option<&Path>,
        kind: TrackerKind,
        key: &str,
        refresh: bool,
    ) -> Result<IssueDetail, ForgeError> {
        let (tracker, scope, host) = self.tracker_for(config, git, path, kind).await?;
        let cache_key = Key::Issue(kind, scope, key.trim().to_owned());
        let fetch = async { tracker.issue(key).await.map(|d| Cached::Issue(Box::new(d))) };
        let fresh = self.cached(cache_key, DETAIL_TTL, refresh, &host, fetch).await?;
        let Cached::Issue(detail) = fresh.value else { unreachable!("key and value kinds match") };
        Ok(*detail)
    }

    async fn tracker_for(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: Option<&Path>,
        kind: TrackerKind,
    ) -> Result<(Arc<dyn IssueTracker>, String, String), ForgeError> {
        let at = match path {
            Some(path) if kind.is_forge() => Some(self.locate(git, path).await?),
            _ => None,
        };
        if let Some(want) = kind.host() {
            let at = at.as_ref().ok_or_else(|| ForgeError::NotConfigured(format!("Pick a project on {} to see its issues.", want.label())))?;
            if at.repo.kind != want {
                return Err(ForgeError::NotConfigured(format!("This project is on {}, not {}.", at.repo.kind.label(), want.label())));
            }
            let tracker = self.host_tracker(config, at).await?;
            return Ok((tracker, at.root.display().to_string(), at.repo.host.clone()));
        }
        // Secret references (`op://…`) are read when a tracker is made.
        let mut resolved = config.clone();
        let read = |value: String| async move { crate::secrets::resolve_async(&value).await.map_err(ForgeError::NotConfigured) };
        match kind {
            TrackerKind::Linear => {
                resolved.linear_api_key = read(resolved.linear_api_key).await?;
                for a in &mut resolved.linear_accounts {
                    if a.id == config.account {
                        a.token = read(std::mem::take(&mut a.token)).await?;
                    }
                }
            }
            _ => {
                resolved.jira_api_token = read(resolved.jira_api_token).await?;
                for a in &mut resolved.jira_sites {
                    if a.id == config.account {
                        a.token = read(std::mem::take(&mut a.token)).await?;
                    }
                }
            }
        }
        let tracker = self.tracker(&resolved, kind)?;
        let scope = format!("{}/{}", config.account, config.team);
        let host = match kind {
            TrackerKind::Linear => "api.linear.app".to_owned(),
            _ if config.account.is_empty() => config.jira_url.clone(),
            _ => config.jira_sites.iter().find(|a| a.id == config.account).map(|a| a.url.clone()).unwrap_or_default(),
        };
        Ok((tracker, scope, host))
    }

    /// The failing checks' cleaned log tails, at most `max` of them.
    pub async fn failing_logs(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: &Path,
        checks: &[Check],
        max: usize,
    ) -> Result<Vec<(Check, String)>, ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let failing: Vec<Check> = checks.iter().filter(|c| c.state == CheckState::Failed).take(max).cloned().collect();
        let logs = failing.iter().map(|c| host.failed_log(c));
        let logs: Vec<Result<String, ForgeError>> = join_all(logs).await;
        Ok(failing.into_iter().zip(logs).map(|(c, log)| (c, log.unwrap_or_default())).collect())
    }

    /// The fetchable ref of a pull request's head on its host.
    pub async fn pr_ref(&self, config: &ForgeConfig, at: &Located, number: u64) -> Result<String, ForgeError> {
        Ok(self.host(config, at).await?.pr_ref(number))
    }

    /// A pull request's diff. Not cached: the Code tab asks once per open.
    pub async fn pull_request_diff(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64) -> Result<String, ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        match host.diff(number).await {
            // Hosts without a diff API: read the pull request's merge ref
            // in the local clone.
            Err(ForgeError::Unsupported(_)) if !at.routed => {
                let pr_ref = host.pr_ref(number);
                git.git(&at.root, ["fetch", "--quiet", &at.repo.remote, &pr_ref])
                    .await
                    .map_err(|e| ForgeError::Failed(format!("Couldn’t fetch the pull request: {e}")))?;
                let out = git
                    .git(&at.root, ["diff", "--no-color", "FETCH_HEAD^1", "FETCH_HEAD"])
                    .await
                    .map_err(|e| ForgeError::Failed(e.to_string()))?;
                Ok(String::from_utf8_lossy(&out).into_owned())
            }
            other => other,
        }
    }

    /// One commit's diff.
    pub async fn commit_diff(&self, config: &ForgeConfig, git: &Git, path: &Path, sha: &str) -> Result<String, ForgeError> {
        let at = self.locate(git, path).await?;
        // A commit already fetched here needs no host.
        if !at.routed()
            && let Ok(out) = git.git(&at.root, ["show", "--format=", "--patch", "--no-color", sha]).await
        {
            return Ok(String::from_utf8_lossy(&out).into_owned());
        }
        self.host(config, &at).await?.commit_diff(sha).await
    }

    /// Where an upload to the repository's host downloads from without a
    /// sign-in (see [`ForgeHost::media_address`]).
    pub async fn media_address(&self, config: &ForgeConfig, git: &Git, path: &Path, url: &str) -> Result<String, ForgeError> {
        let at = self.locate(git, path).await?;
        self.host(config, &at).await?.media_address(url).await
    }

    /// A check's log: the failing part of a failed check, else its end.
    pub async fn check_log(&self, config: &ForgeConfig, git: &Git, path: &Path, check: &Check) -> Result<String, ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        if check.job.is_empty() {
            return Err(ForgeError::NotConfigured(format!("{} doesn’t keep its log on {}; open it to read it.", check.name, at.repo.kind.label())));
        }
        let failing = if check.state == CheckState::Failed { host.failed_log(check).await.unwrap_or_default() } else { String::new() };
        let log = if failing.trim().is_empty() { host.job_log(check).await? } else { failing };
        Ok(log_tail(&log))
    }

    // ── Writes ───────────────────────────────────────────────────────────

    pub async fn submit_review(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: &Path,
        number: u64,
        review: ReviewSubmission,
    ) -> Result<(), ForgeError> {
        let at = self.locate(git, path).await?;
        let result = self.host(config, &at).await?.submit_review(number, review).await;
        self.invalidate(&at.root);
        result
    }

    /// Reruns the pull request's failed checks (or their whole runs).
    pub async fn rerun_checks(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64, failed_only: bool) -> Result<(), ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let detail = host.pull_request(number).await?;
        let checks: Vec<Check> = detail
            .checks
            .into_iter()
            .filter(|c| !c.job.is_empty() && (!failed_only || matches!(c.state, CheckState::Failed | CheckState::Cancelled)))
            .collect();
        if checks.is_empty() {
            return Err(ForgeError::NotConfigured(if failed_only {
                "No failed checks that Orbit can run again; rerun them where they ran.".into()
            } else {
                "None of these checks are runs Orbit can start again.".into()
            }));
        }
        let result = host.rerun(checks, failed_only).await;
        self.invalidate(&at.root);
        result
    }

    /// Approves the workflow runs from a fork that wait for a maintainer.
    pub async fn approve_workflows(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64) -> Result<usize, ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let runs = host.pull_request(number).await?.waiting_runs;
        if runs.is_empty() {
            return Err(ForgeError::NotConfigured("No workflow runs are waiting for approval.".into()));
        }
        let count = runs.len();
        let result = host.approve_runs(runs).await;
        self.invalidate(&at.root);
        result.map(|()| count)
    }

    pub async fn update(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64, action: PrAction) -> Result<(), ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let head = match action {
            PrAction::DeleteBranch => {
                let pr = host.pull_request(number).await?.pr;
                if pr.cross_repo {
                    return Err(ForgeError::NotConfigured("The branch is in a fork; delete it there.".into()));
                }
                pr.head
            }
            _ => String::new(),
        };
        let result = host.update(number, action, head).await;
        self.invalidate(&at.root);
        result
    }

    pub async fn merge(&self, config: &ForgeConfig, git: &Git, path: &Path, request: MergeRequest) -> Result<(), ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let result = host.merge(request).await;
        self.invalidate(&at.root);
        result
    }

    /// Points a pull request at another base branch.
    pub async fn retarget(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64, base: &str) -> Result<(), ForgeError> {
        let at = self.locate(git, path).await?;
        let result = self.host(config, &at).await?.retarget(number, base).await;
        self.invalidate(&at.root);
        result
    }

    /// Opens a pull request; returns its address.
    pub async fn open_pull_request(&self, config: &ForgeConfig, git: &Git, path: &Path, request: OpenRequest) -> Result<String, ForgeError> {
        if request.title.trim().is_empty() {
            return Err(ForgeError::NotConfigured("A pull request needs a title.".into()));
        }
        let at = self.locate(git, path).await?;
        let result = self.host(config, &at).await?.open(request).await;
        self.invalidate(&at.root);
        result
    }

    /// Edits a pull request; replies `Reply::Text` with the new pull
    /// request's address after a revert, else `Reply::Done`.
    pub async fn edit_pull_request(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64, edit: PrEdit) -> Result<Reply, ForgeError> {
        if let PrEdit::Describe { title, .. } = &edit
            && title.trim().is_empty()
        {
            return Err(ForgeError::NotConfigured("A pull request needs a title.".into()));
        }
        if let PrEdit::Comment { body } | PrEdit::Reply { body, .. } | PrEdit::EditComment { body, .. } = &edit
            && body.trim().is_empty()
        {
            return Err(ForgeError::NotConfigured("Write a comment first.".into()));
        }
        let at = self.locate(git, path).await?;
        let result = self.host(config, &at).await?.edit(number, edit).await;
        self.invalidate(&at.root);
        Ok(match result? {
            Some(url) => Reply::Text(url),
            None => Reply::Done,
        })
    }

    /// Changes an issue on its tracker and drops what was cached about it.
    pub async fn edit_issue(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: Option<&Path>,
        kind: TrackerKind,
        key: &str,
        edit: IssueEdit,
    ) -> Result<(), ForgeError> {
        match &edit {
            IssueEdit::Comment { body } | IssueEdit::InternalNote { body } | IssueEdit::EditComment { body, .. } if body.trim().is_empty() => {
                return Err(ForgeError::NotConfigured("Write a comment first.".into()));
            }
            IssueEdit::Describe { title, .. } if title.trim().is_empty() => {
                return Err(ForgeError::NotConfigured("An issue needs a title.".into()));
            }
            _ => {}
        }
        let (tracker, scope, _) = self.tracker_for(config, git, path, kind).await?;
        let result = tracker.edit(key, edit).await;
        self.forget_issues(kind, &scope);
        result
    }

    /// Opens an issue; returns its key and address.
    pub async fn create_issue(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: Option<&Path>,
        kind: TrackerKind,
        mut issue: NewIssue,
    ) -> Result<(String, String), ForgeError> {
        issue.title = issue.title.trim().to_owned();
        if issue.title.is_empty() {
            return Err(ForgeError::NotConfigured("An issue needs a title.".into()));
        }
        issue.labels.retain(|l| !l.trim().is_empty());
        issue.assignees.retain(|a| !a.trim().is_empty());
        if issue.team.trim().is_empty() {
            issue.team = config.team.clone();
        }
        let (tracker, scope, _) = self.tracker_for(config, git, path, kind).await?;
        let result = tracker.create(issue).await;
        self.forget_issues(kind, &scope);
        result
    }

    /// The account's teams (Linear) or projects (Jira).
    pub async fn teams(&self, config: &ForgeConfig, git: &Git, kind: TrackerKind) -> Result<Vec<PickerItem>, ForgeError> {
        let (tracker, _, _) = self.tracker_for(config, git, None, kind).await?;
        tracker.teams().await
    }

    fn forget_issues(&self, kind: TrackerKind, scope: &str) {
        let mut state = self.state.lock().unwrap();
        state.cache.retain(|k, _| !matches!(k, Key::Issues(t, s, _) | Key::Issue(t, s, _) if *t == kind && s == scope));
    }

    /// Starts `gh`'s device sign-in for `host` and returns the code to
    /// enter; the sign-in finishes in the background.
    pub async fn sign_in(&self, config: &ForgeConfig, kind: ForgeKind, host: &str) -> Result<DeviceSignIn, ForgeError> {
        if kind != ForgeKind::GitHub {
            return Err(ForgeError::NotConfigured(format!("{} signs in with a token; add one in Settings › Source control › Hosts.", kind.label())));
        }
        let gh = config.program(kind)?;
        let started = github::device_sign_in(&gh, host).await?;
        // The sign-in state is read again once it finishes.
        let state = self.state.clone();
        tokio::spawn(async move {
            let _ = started.done.await;
            state.lock().unwrap().cache.retain(|k, _| !matches!(k, Key::Auth(_)));
        });
        Ok(started.code)
    }

    /// Detects the host of every project folder again, ignoring what was
    /// cached, with each host's CLI, accounts and sign-in state.
    pub async fn rescan(&self, config: &ForgeConfig, git: &Git, paths: &[PathBuf]) -> Vec<DetectedHost> {
        {
            let mut state = self.state.lock().unwrap();
            state.located.clear();
            state.tokens.clear();
            state.cache.retain(|k, _| !matches!(k, Key::Auth(_)));
        }
        let mut hosts: Vec<DetectedHost> = Vec::new();
        for path in paths {
            let Ok(at) = self.locate(git, path).await else { continue };
            if let Some(found) = hosts.iter_mut().find(|h| h.kind == at.repo.kind && h.host == at.repo.host) {
                if !found.repos.contains(&at.repo.path) {
                    found.repos.push(at.repo.path.clone());
                }
                continue;
            }
            let (auth, accounts) = self.auth(config, &at).await;
            let settings = config.host_settings(at.repo.kind, &at.repo.host);
            hosts.push(DetectedHost {
                kind: at.repo.kind,
                host: at.repo.host.clone(),
                repos: vec![at.repo.path.clone()],
                program: program_name(at.repo.kind).into(),
                auth,
                accounts,
                disabled: settings.is_some_and(|s| s.disabled),
                token: settings.is_some_and(|s| !s.token.is_empty()),
            });
        }
        // Hosts set up in Settings that no project uses yet.
        for s in &config.hosts {
            if !hosts.iter().any(|h| h.kind == s.kind && h.host == s.host) {
                hosts.push(DetectedHost {
                    kind: s.kind,
                    host: s.host.clone(),
                    repos: Vec::new(),
                    program: program_name(s.kind).into(),
                    auth: if s.disabled { ForgeAuth::Disabled } else { ForgeAuth::Ready { account: s.account.clone() } },
                    accounts: Vec::new(),
                    disabled: s.disabled,
                    token: !s.token.is_empty(),
                });
            }
        }
        for host in &mut hosts {
            host.repos.sort();
        }
        hosts.sort_by(|a, b| (a.host.as_str(), a.kind.label()).cmp(&(b.host.as_str(), b.kind.label())));
        hosts
    }

    pub async fn disable_auto_merge(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64) -> Result<(), ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let result = host.disable_auto_merge(number).await;
        self.invalidate(&at.root);
        result
    }

    /// Drops everything cached for a repository (after a push or merge).
    pub fn invalidate(&self, root: &Path) {
        let mut state = self.state.lock().unwrap();
        state.cache.retain(|key, _| matches!(key, Key::Auth(_)) || key.path() != Some(root));
    }

    /// Drops Linear and Jira results (their credentials changed).
    pub fn forget_trackers(&self) {
        let mut state = self.state.lock().unwrap();
        state.cache.retain(|key, _| !matches!(key, Key::Issues(k, ..) | Key::Issue(k, ..) if !k.is_forge()));
        state.limits.retain(|host, _| host != "api.linear.app" && !host.starts_with("https://"));
    }

    /// Drops everything cached for the repository containing `path`.
    pub fn invalidate_path(&self, path: &Path) {
        let located: Vec<PathBuf> = {
            let state = self.state.lock().unwrap();
            state
                .located
                .iter()
                .filter(|(p, _)| path.starts_with(p) || p.starts_with(path))
                .filter_map(|(_, (found, _))| found.as_ref().ok().map(|l| l.root.clone()))
                .collect()
        };
        for root in located {
            self.invalidate(&root);
        }
        self.invalidate(path);
    }

    // ── Cache ────────────────────────────────────────────────────────────

    fn peek(&self, key: &Key) -> Option<Cached> {
        self.state.lock().unwrap().cache.get(key).map(|e| e.value.clone())
    }

    /// Serves `key` from the cache when fresh enough, else runs `fetch`
    /// (one at a time per key). While `host` is rate limited, nothing is
    /// fetched and the last value is served with a note.
    async fn cached(
        &self,
        key: Key,
        ttl: Duration,
        refresh: bool,
        host: &str,
        fetch: impl Future<Output = Result<Cached, ForgeError>>,
    ) -> Result<Fresh<Cached>, ForgeError> {
        let gate = self.state.lock().unwrap().gates.entry(key.clone()).or_default().clone();
        let _turn = gate.lock().await;
        let max_age = if refresh { MIN_REFRESH } else { ttl };
        let existing = {
            let state = self.state.lock().unwrap();
            state.cache.get(&key).map(|e| (e.value.clone(), e.at, e.fetched_ms))
        };
        if let Some((value, at, fetched_ms)) = &existing
            && at.elapsed() < max_age
        {
            return Ok(Fresh { value: value.clone(), fetched_ms: *fetched_ms, stale: None });
        }
        if let Some(until) = self.limited_until(host) {
            let error = ForgeError::RateLimited { host: host.to_owned(), reset_ms: until };
            return match existing {
                Some((value, _, fetched_ms)) => Ok(Fresh { value, fetched_ms, stale: Some(stale_note(&error, fetched_ms)) }),
                None => Err(error),
            };
        }
        match fetch.await {
            Ok(value) => {
                let fetched_ms = now_ms();
                let mut state = self.state.lock().unwrap();
                if !host.is_empty() {
                    state.limits.remove(host);
                }
                state.cache.insert(key, Entry { value: value.clone(), at: Instant::now(), fetched_ms });
                if state.cache.len() > CACHE_ENTRIES {
                    let oldest = state.cache.iter().min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone());
                    if let Some(oldest) = oldest {
                        state.cache.remove(&oldest);
                        state.gates.remove(&oldest);
                    }
                }
                Ok(Fresh { value, fetched_ms, stale: None })
            }
            Err(error) => {
                let error = match error {
                    ForgeError::RateLimited { host: limited, reset_ms } => {
                        let until = self.note_limit(if host.is_empty() { &limited } else { host }, reset_ms);
                        ForgeError::RateLimited { host: limited, reset_ms: until }
                    }
                    other => other,
                };
                // Transient failures keep showing what was there.
                let transient = matches!(error, ForgeError::RateLimited { .. } | ForgeError::Offline(_));
                match existing {
                    Some((value, _, fetched_ms)) if transient => {
                        Ok(Fresh { value, fetched_ms, stale: Some(stale_note(&error, fetched_ms)) })
                    }
                    _ => Err(error),
                }
            }
        }
    }

    fn limited_until(&self, host: &str) -> Option<u64> {
        let state = self.state.lock().unwrap();
        state.limits.get(host).map(|l| l.until_ms).filter(|&until| until > now_ms())
    }

    /// Records a rate limit and returns when Orbit will ask again.
    fn note_limit(&self, host: &str, reset_ms: u64) -> u64 {
        let mut state = self.state.lock().unwrap();
        let limit = state.limits.entry(host.to_owned()).or_insert(Limit { until_ms: 0, strikes: 0 });
        limit.strikes += 1;
        let backoff = LIMIT_BACKOFF.saturating_mul(1 << (limit.strikes - 1).min(4)).min(LIMIT_MAX);
        limit.until_ms = if reset_ms > now_ms() { reset_ms } else { now_ms() + backoff.as_millis() as u64 };
        limit.until_ms
    }
}

fn stale_note(error: &ForgeError, fetched_ms: u64) -> String {
    let age = now_ms().saturating_sub(fetched_ms) / 60_000;
    let when = match age {
        0 => "just now".to_owned(),
        1 => "a minute ago".to_owned(),
        n => format!("{n} minutes ago"),
    };
    format!("Showing what was loaded {when}. {error}")
}

/// The name of the program Orbit uses for a host, empty when it talks to
/// its API with a token.
fn program_name(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "gh",
        ForgeKind::GitLab => "glab",
        ForgeKind::AzureDevOps => "az",
        ForgeKind::Gitea => "tea",
        ForgeKind::Bitbucket => "",
    }
}

/// Page `page` of `comments` (oldest first), counting back from the
/// newest [`COMMENT_PAGE`] (page 0), and whether older ones remain.
pub(crate) fn comment_page(mut comments: Vec<Comment>, page: u32) -> (Vec<Comment>, bool) {
    let end = comments.len().saturating_sub(COMMENT_PAGE * page as usize);
    let start = end.saturating_sub(COMMENT_PAGE);
    comments.truncate(end);
    let page: Vec<Comment> = comments.drain(start..).collect();
    (page, start > 0)
}

async fn locate_uncached(git: &Git, path: &Path, known: &[(String, ForgeKind)]) -> Result<Located, ForgeError> {
    let info = git.repo(path).await.map_err(|e| ForgeError::NotConfigured(e.to_string()))?;
    // Raw config values: `remote get-url` would expand `insteadOf` rewrites.
    let out = git
        .git(&info.root, ["config", "--get-regexp", r"^remote\..*\.url$"])
        .await
        .map_err(|_| ForgeError::NotConfigured("This repository has no remote, so it has no pull requests.".into()))?;
    let remotes = remote::parse_remote_config(&String::from_utf8_lossy(&out));
    let repo = remote::pick_remote_known(&remotes, known).ok_or_else(|| {
        ForgeError::NotConfigured(match remotes.first() {
            Some((_, url)) => format!("Orbit can’t tell which service hosts {url}."),
            None => "This repository has no remote, so it has no pull requests.".into(),
        })
    })?;
    Ok(Located { root: info.root.clone(), repo, routed: false })
}

/// Runs futures concurrently on the current task and returns their results
/// in input order.
async fn join_all<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    use std::task::Poll;
    let mut futures: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut results: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut done = true;
        for (future, result) in futures.iter_mut().zip(results.iter_mut()) {
            if result.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *result = Some(value),
                    Poll::Pending => done = false,
                }
            }
        }
        if done { Poll::Ready(()) } else { Poll::Pending }
    })
    .await;
    results.into_iter().map(|r| r.expect("every future finished")).collect()
}

#[cfg(test)]
mod tests;
