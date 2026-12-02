//! The cache, request coalescing and rate-limit handling, without a host.

use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

fn prs(n: u64) -> Cached {
    Cached::Prs(vec![PullRequest { number: n, ..Default::default() }])
}

fn number(fresh: &Fresh<Cached>) -> u64 {
    match &fresh.value {
        Cached::Prs(p) => p[0].number,
        _ => panic!("wrong kind"),
    }
}

fn key() -> Key {
    Key::Prs(PathBuf::from("/repo"), PrFilter::Open, PAGE)
}

#[tokio::test]
async fn fresh_results_are_served_from_the_cache() {
    let forge = Forge::default();
    let calls = AtomicU32::new(0);
    let fetch = || async {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(prs(1))
    };
    forge.cached(key(), LIST_TTL, false, "github.com", fetch()).await.unwrap();
    forge.cached(key(), LIST_TTL, false, "github.com", fetch()).await.unwrap();
    // A refresh inside the minimum age is also served from the cache.
    forge.cached(key(), LIST_TTL, true, "github.com", fetch()).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // An expired entry is refetched.
    forge.cached(key(), Duration::ZERO, false, "github.com", fetch()).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn concurrent_requests_share_one_fetch() {
    let forge = Forge::default();
    let calls = Arc::new(AtomicU32::new(0));
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let (forge, calls) = (forge.clone(), calls.clone());
        tasks.push(tokio::spawn(async move {
            let fetch = async {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(prs(5))
            };
            number(&forge.cached(key(), LIST_TTL, false, "github.com", fetch).await.unwrap())
        }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap(), 5);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_rate_limit_serves_the_last_result_and_stops_asking() {
    let forge = Forge::default();
    forge.cached(key(), LIST_TTL, false, "github.com", async { Ok(prs(1)) }).await.unwrap();
    let limited = async { Err(ForgeError::RateLimited { host: "github.com".into(), reset_ms: 0 }) };
    let fresh = forge.cached(key(), Duration::ZERO, false, "github.com", limited).await.unwrap();
    assert_eq!(number(&fresh), 1);
    let note = fresh.stale.expect("a stale note");
    assert!(note.contains("rate limit"), "{note}");
    // While limited, nothing is fetched at all.
    let calls = AtomicU32::new(0);
    let fetch = async {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(prs(2))
    };
    let fresh = forge.cached(key(), Duration::ZERO, true, "github.com", fetch).await.unwrap();
    assert_eq!((number(&fresh), calls.load(Ordering::SeqCst)), (1, 0));
    // Another host is unaffected, and an uncached key reports the limit.
    let other = Key::Prs(PathBuf::from("/other"), PrFilter::Open, PAGE);
    let err = forge.cached(other, LIST_TTL, false, "github.com", async { Ok(prs(3)) }).await.err().unwrap();
    assert!(matches!(err, ForgeError::RateLimited { reset_ms, .. } if reset_ms > now_ms()));
    let gl = Key::Prs(PathBuf::from("/gl"), PrFilter::Open, PAGE);
    assert!(forge.cached(gl, LIST_TTL, false, "gitlab.com", async { Ok(prs(4)) }).await.is_ok());
}

#[tokio::test]
async fn failures_that_are_not_transient_are_reported() {
    let forge = Forge::default();
    forge.cached(key(), LIST_TTL, false, "github.com", async { Ok(prs(1)) }).await.unwrap();
    let signed_out = async { Err(ForgeError::SignedOut { program: "gh".into(), fix: "gh auth login".into() }) };
    let err = forge.cached(key(), Duration::ZERO, false, "github.com", signed_out).await.err().unwrap();
    assert!(err.to_string().contains("gh auth login"));
}

#[tokio::test]
async fn invalidation_drops_one_repository() {
    let forge = Forge::default();
    let other = Key::Pr(PathBuf::from("/other"), 1);
    forge.cached(key(), LIST_TTL, false, "", async { Ok(prs(1)) }).await.unwrap();
    forge.cached(other.clone(), LIST_TTL, false, "", async { Ok(prs(9)) }).await.unwrap();
    forge.invalidate(Path::new("/repo"));
    assert!(forge.peek(&key()).is_none());
    assert!(forge.peek(&other).is_some());
}

#[tokio::test]
async fn join_all_keeps_input_order() {
    let slow = async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        1
    };
    let fast = async { 2 };
    let fast2 = async { 3 };
    assert_eq!(join_all([Box::pin(slow) as Pin<Box<dyn Future<Output = i32> + Send>>, Box::pin(fast), Box::pin(fast2)]).await, vec![1, 2, 3]);
}

/// Serves one HTTP response on loopback and returns the request it got.
async fn serve_once(status: u16, body: String) -> (String, tokio::task::JoinHandle<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        // Headers, then the body by Content-Length.
        loop {
            let n = socket.read(&mut buf).await.unwrap();
            request.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&request).to_string();
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break;
                }
            }
            if n == 0 {
                break;
            }
        }
        let response = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        socket.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&request).into_owned()
    });
    (format!("http://{addr}"), task)
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/forge/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[tokio::test]
async fn linear_is_asked_with_the_key_over_http() {
    let (url, server) = serve_once(200, fixture("linear_assigned.json")).await;
    let linear = linear::Linear { api_key: "lin_api_KEY".into(), endpoint: format!("{url}/graphql"), team: String::new() };
    let issues = linear.issues(&IssueQuery::default()).await.unwrap();
    assert_eq!(issues.len(), 2);
    let request = server.await.unwrap().to_ascii_lowercase();
    assert!(request.starts_with("post /graphql"), "{request}");
    assert!(request.contains("authorization: lin_api_key"), "personal keys go without Bearer");
    assert!(request.contains("assignedissues"));

    let (url, server) = serve_once(400, fixture("linear_auth_error.json")).await;
    let linear = linear::Linear { api_key: "bad".into(), endpoint: format!("{url}/graphql"), team: String::new() };
    let err = linear.issues(&IssueQuery::default()).await.err().unwrap();
    assert!(matches!(err, ForgeError::TrackerAuth { .. }), "{err:?}");
    server.await.unwrap();
}

#[tokio::test]
async fn a_linear_key_can_be_a_1password_reference() {
    crate::secrets::remember("op://Tests/Linear/credential", "lin_api_FROM_OP");
    let (url, server) = serve_once(200, fixture("linear_assigned.json")).await;
    let config = ForgeConfig {
        linear_api_key: "op://Tests/Linear/credential".into(),
        linear_endpoint: Some(format!("{url}/graphql")),
        ..Default::default()
    };
    let list = Forge::default().issues(&config, &Git::new(crate::git::GitConfig::new(std::env::temp_dir())), None, TrackerKind::Linear, "", true).await.unwrap();
    assert_eq!(list.items.len(), 2);
    let request = server.await.unwrap().to_ascii_lowercase();
    assert!(request.contains("authorization: lin_api_from_op"), "the secret, not the reference, was sent");
}

#[tokio::test]
async fn jira_cloud_uses_basic_auth_and_the_jql_search() {
    let (url, server) = serve_once(200, fixture("jira_search.json")).await;
    let jira = jira::Jira { site: url, email: "a@acme.com".into(), token: "TOKEN".into(), project: String::new() };
    let issues = jira.issues(&IssueQuery::default()).await.unwrap();
    assert_eq!(issues[0].key, "PROJ-7");
    let request = server.await.unwrap();
    assert!(request.starts_with("GET /rest/api/3/search/jql?jql=assignee%20%3D%20currentUser%28%29"), "{request}");
    let basic = format!("Basic {}", http::base64("a@acme.com:TOKEN"));
    assert!(request.to_ascii_lowercase().contains(&format!("authorization: {}", basic.to_ascii_lowercase())));

    let (url, server) = serve_once(401, "{}".into()).await;
    let server_dc = jira::Jira { site: url, email: String::new(), token: "PAT".into(), project: String::new() };
    let err = server_dc.issue("OPS-1").await.err().unwrap();
    assert!(err.to_string().contains("personal access token"), "{err}");
    let request = server.await.unwrap();
    assert!(request.starts_with("GET /rest/api/2/issue/OPS-1"), "{request}");
    assert!(request.contains("Bearer PAT"));
}

#[tokio::test]
async fn plain_http_is_refused_off_loopback() {
    let err = http::send("GET", "http://example.com/x", &[], None).await.err().unwrap();
    assert!(err.to_string().contains("https://"), "{err}");
}

/// Live: TLS with the system's roots against the real Linear endpoint,
/// with no key (Linear answers "authentication required"). Run with
/// `--ignored` on a machine with network access.
#[tokio::test]
#[ignore]
async fn live_tls_reaches_linear() {
    let linear = linear::Linear::new("not-a-key".into());
    let err = linear.issues(&IssueQuery::default()).await.err().unwrap();
    assert!(matches!(err, ForgeError::TrackerAuth { .. }), "{err:?}");
}

/// A loopback server that answers by route: the first `(method, path
/// prefix)` that matches gives the status and body. Every request line and
/// body is recorded, in order.
async fn serve_routes(routes: Vec<(&'static str, &'static str, u16, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            let routes = routes.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request).into_owned();
                let line = text.lines().next().unwrap_or_default().to_owned();
                let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
                log.lock().unwrap().push(format!("{line} {body}").trim().to_owned());
                let mut parts = line.split_whitespace();
                let (method, path) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
                let (status, answer) = routes
                    .iter()
                    .find(|(m, p, ..)| *m == method && path.starts_with(p))
                    .map(|(_, _, s, b)| (*s, b.clone()))
                    .unwrap_or((404, r#"{"message":"no route"}"#.into()));
                let response =
                    format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len());
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), seen)
}

fn git() -> Git {
    Git::new(crate::git::GitConfig::new(std::env::temp_dir()))
}

/// A Forgejo repository on another machine, reached through the API.
fn routed(kind: ForgeKind, host: &str, path: &str) -> (tempfile::TempDir, Forge, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let forge = Forge::default();
    let repo = ForgeRepo { kind, host: host.into(), path: path.into(), web_url: format!("https://{host}/{path}"), remote: "origin".into() };
    let root = dir.path().to_owned();
    forge.route(&root, repo);
    (dir, forge, root)
}

fn with_token(kind: ForgeKind, host: &str, base: &str) -> ForgeConfig {
    ForgeConfig {
        hosts: vec![HostSettings { kind, host: host.into(), token: "TOKEN".into(), ..Default::default() }],
        api_base: Some(base.into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn forgejo_pull_requests_and_issues_go_through_its_api() {
    let pr = r#"{"number":3,"title":"Faster","state":"open","merged":false,"user":{"login":"ana"},"html_url":"https://codeberg.org/o/r/pulls/3",
        "head":{"ref":"fast","sha":"abc","repo":{"full_name":"o/r"}},"base":{"ref":"main","repo":{"full_name":"o/r"}},"mergeable":true,
        "requested_reviewers":[{"login":"me"}],"labels":[]}"#;
    let (base, seen) = serve_routes(vec![
        ("GET", "/repos/o/r/pulls?", 200, format!("[{pr}]")),
        ("GET", "/repos/o/r/pulls/3/reviews", 200, r#"[{"user":{"login":"bo"},"state":"APPROVED","body":"ok"}]"#.into()),
        ("GET", "/repos/o/r/pulls/3/commits", 200, r#"[{"sha":"abc","commit":{"message":"Faster\n\nbody","author":{"name":"Ana"}}}]"#.into()),
        ("GET", "/repos/o/r/pulls/3", 200, pr.into()),
        ("POST", "/repos/o/r/pulls/3/merge", 200, String::new()),
        ("GET", "/repos/o/r/issues/3/comments", 200, "[]".into()),
        ("GET", "/repos/o/r/commits/abc/status", 200, r#"{"statuses":[{"context":"ci","status":"failure"}]}"#.into()),
        ("GET", "/repos/o/r/labels", 200, r#"[{"id":7,"name":"bug"}]"#.into()),
        ("POST", "/repos/o/r/issues", 201, r#"{"number":12,"html_url":"https://codeberg.org/o/r/issues/12"}"#.into()),
        ("GET", "/repos/o/r/issues?", 200, "[]".into()),
        ("GET", "/repos/o/r", 200, r#"{"allow_squash_merge":true,"allow_merge_commits":false,"allow_rebase":true}"#.into()),
        ("GET", "/user", 200, r#"{"login":"me"}"#.into()),
    ])
    .await;
    let (_dir, forge, root) = routed(ForgeKind::Gitea, "codeberg.org", "o/r");
    let config = with_token(ForgeKind::Gitea, "codeberg.org", &base);
    let git = git();

    let info = forge.info(&config, &git, &root).await;
    assert_eq!(info.auth, ForgeAuth::Ready { account: "me".into() });
    let list = forge.pull_requests(&config, &git, &root, PrFilter::ReviewRequested, false).await.unwrap();
    assert_eq!(list.items.iter().map(|p| p.number).collect::<Vec<_>>(), vec![3]);
    let detail = forge.pull_request(&config, &git, &root, 3, false).await.unwrap().value;
    assert_eq!((detail.head_sha.as_str(), detail.mergeable), ("abc", Mergeability::Clean));
    assert_eq!(detail.merge_methods, vec![MergeMethod::Squash, MergeMethod::Rebase]);
    assert_eq!(detail.checks[0].state, CheckState::Failed);
    assert_eq!((detail.reviews[0].state, detail.commits[0].title.as_str()), (ReviewState::Approved, "Faster"));
    let request = MergeRequest { number: 3, method: MergeMethod::Squash, head_sha: "abc".into(), delete_branch: true, ..Default::default() };
    forge.merge(&config, &git, &root, request).await.unwrap();
    let issue = NewIssue { title: "Crash".into(), body: "Steps".into(), labels: vec!["bug".into()], ..Default::default() };
    let created = forge.create_issue(&config, &git, Some(&root), TrackerKind::Forgejo, issue).await.unwrap();
    assert_eq!(created, ("#12".to_owned(), "https://codeberg.org/o/r/issues/12".to_owned()));
    let query = IssueQuery { labels: vec!["bug".into()], assignee: "@me".into(), ..Default::default() };
    forge.issue_list(&config, &git, Some(&root), TrackerKind::Forgejo, query, false).await.unwrap();

    let seen = seen.lock().unwrap().clone();
    let find = |part: &str| seen.iter().find(|l| l.contains(part)).cloned().unwrap_or_else(|| panic!("no {part} in {seen:#?}"));
    let merge = find("POST /repos/o/r/pulls/3/merge");
    assert!(merge.contains(r#""Do":"squash""#) && merge.contains(r#""head_commit_id":"abc""#), "{merge}");
    assert!(find("POST /repos/o/r/issues ").contains(r#""labels":[7]"#));
    let list = find("GET /repos/o/r/issues?");
    assert!(list.contains("labels=bug") && list.contains("assigned_by=me"), "{list}");
}

#[tokio::test]
async fn bitbucket_and_azure_need_a_token_and_read_with_one() {
    let (_dir, forge, root) = routed(ForgeKind::Bitbucket, "bitbucket.org", "team/app");
    let git = git();
    let info = forge.info(&ForgeConfig::default(), &git, &root).await;
    assert_eq!(info.auth, ForgeAuth::NeedsToken, "no token, no CLI");
    let err = forge.pull_requests(&ForgeConfig::default(), &git, &root, PrFilter::Open, false).await.unwrap_err();
    assert!(err.to_string().contains("Settings › Source control › Hosts"), "{err}");

    let pr = r#"{"id":4,"title":"Fix","state":"OPEN","author":{"display_name":"Ana"},"source":{"branch":{"name":"fix"},"repository":{"full_name":"team/app"}},
        "destination":{"branch":{"name":"main"},"repository":{"full_name":"team/app"}},"links":{"html":{"href":"https://bitbucket.org/team/app/pull-requests/4"}}}"#;
    let (base, seen) = serve_routes(vec![("GET", "/repositories/team/app/pullrequests?", 200, format!(r#"{{"values":[{pr}]}}"#))]).await;
    let config = with_token(ForgeKind::Bitbucket, "bitbucket.org", &base);
    let list = forge.pull_requests(&config, &git, &root, PrFilter::Open, false).await.unwrap();
    assert_eq!(list.items[0].head, "fix");
    assert!(seen.lock().unwrap()[0].contains("state=OPEN"));

    let (_dir, forge, root) = routed(ForgeKind::AzureDevOps, "dev.azure.com", "acme/web/site");
    let (base, seen) = serve_routes(vec![(
        "GET",
        "/web/_apis/git/repositories/site/pullrequests",
        200,
        r#"{"value":[{"pullRequestId":9,"title":"Docs","status":"active","isDraft":true,"sourceRefName":"refs/heads/docs","targetRefName":"refs/heads/main","createdBy":{"displayName":"Bo"},"reviewers":[{"vote":10}]}]}"#.into(),
    )])
    .await;
    let config = with_token(ForgeKind::AzureDevOps, "dev.azure.com", &base);
    let list = forge.pull_requests(&config, &git, &root, PrFilter::Open, false).await.unwrap();
    let pr = &list.items[0];
    assert_eq!((pr.number, pr.state, pr.review, pr.head.as_str()), (9, PrState::Draft, ReviewDecision::Approved, "docs"));
    assert_eq!(pr.url, "https://dev.azure.com/acme/web/_git/site/pullrequest/9");
    assert!(seen.lock().unwrap()[0].contains("searchCriteria.status=active"));
}

#[tokio::test]
async fn a_turned_off_host_is_not_asked() {
    let (_dir, forge, root) = routed(ForgeKind::Gitea, "codeberg.org", "o/r");
    let mut config = with_token(ForgeKind::Gitea, "codeberg.org", "http://127.0.0.1:9");
    config.hosts[0].disabled = true;
    let git = git();
    assert_eq!(forge.info(&config, &git, &root).await.auth, ForgeAuth::Disabled);
    let err = forge.pull_requests(&config, &git, &root, PrFilter::Open, false).await.unwrap_err();
    assert!(matches!(err, ForgeError::Disabled { .. }), "{err:?}");
}

#[test]
fn comments_page_back_from_the_newest() {
    let comments: Vec<Comment> = (0..70).map(|i| Comment { body: i.to_string(), ..Default::default() }).collect();
    let (newest, more) = comment_page(comments.clone(), 0);
    assert_eq!((newest.first().unwrap().body.as_str(), newest.len(), more), ("40", 30, true));
    let (older, more) = comment_page(comments.clone(), 1);
    assert_eq!((older.first().unwrap().body.as_str(), older.len(), more), ("10", 30, true));
    let (oldest, more) = comment_page(comments, 2);
    assert_eq!((oldest.len(), more), (10, false));
}

#[tokio::test]
async fn a_busy_background_watch_leaves_foreground_slots_free() {
    let forge = Forge::default();
    // The watch polls as hard as it can: every background slot is taken.
    let busy = forge.permits_for(true).acquire_many_owned(BACKGROUND_PROCESSES as u32).await.unwrap();
    assert_eq!(forge.permits_for(true).available_permits(), 0);
    // A read someone waits on still has all of its slots.
    let foreground = forge.permits_for(false);
    assert_eq!(foreground.available_permits(), MAX_PROCESSES);
    let reads = tokio::time::timeout(Duration::from_millis(200), foreground.acquire_many(MAX_PROCESSES as u32)).await;
    assert!(reads.is_ok(), "a foreground read waited on the background watch");
    drop(busy);
}
