//! Linear through its GraphQL API, with the user's personal API key.

use orbit_proto::*;
use sonic_rs::{JsonValueTrait as _, Value};

use super::json::{self, arr, s, time};
use super::{BoxFuture, ForgeError, IssueTracker, http};

const ENDPOINT: &str = "https://api.linear.app/graphql";

/// The fields every issue query selects.
const ISSUE_FIELDS: &str = "identifier title url branchName updatedAt \
state { name type } assignee { displayName name } creator { displayName name } labels { nodes { name } }";

pub(crate) struct Linear {
    pub api_key: String,
    /// Overridden by tests to point at a local server.
    pub endpoint: String,
    /// The team key the Orbit project is bound to; empty for every team.
    pub team: String,
}

impl Linear {
    pub fn new(api_key: String) -> Self {
        Self { api_key, endpoint: ENDPOINT.into(), team: String::new() }
    }

    /// A mutation that answers `success`.
    async fn mutate(&self, query: &str, variables: &str, field: &str) -> Result<Value, ForgeError> {
        let data = self.query(query, variables).await?;
        if !json::b(&data, &format!("{field}/success")) {
            return Err(ForgeError::Failed("Linear didn’t make the change.".into()));
        }
        Ok(data)
    }

    /// The issue's id, team id and its team's workflow states.
    async fn issue_ids(&self, key: &str) -> Result<(String, String, Vec<(String, String, String)>), ForgeError> {
        let q = "query($id: String!) { issue(id: $id) { id team { id states { nodes { id name type } } } } }";
        let data = self.query(q, &format!("{{\"id\":{}}}", json::quote(key))).await?;
        let issue = json::at(&data, "issue").ok_or_else(|| ForgeError::NotFound(format!("Linear has no issue {key}.")))?;
        let states = arr(issue, "team/states/nodes").iter().map(|st| (s(st, "id"), s(st, "name"), s(st, "type"))).collect();
        Ok((s(issue, "id"), s(issue, "team/id"), states))
    }

    async fn update(&self, id: &str, input: &str) -> Result<(), ForgeError> {
        let q = "mutation($id: String!, $input: IssueUpdateInput!) { issueUpdate(id: $id, input: $input) { success } }";
        self.mutate(q, &format!("{{\"id\":{},\"input\":{input}}}", json::quote(id)), "issueUpdate").await.map(drop)
    }

    /// The id of the team with `key`, else the user's first team.
    async fn team_id(&self, key: &str) -> Result<String, ForgeError> {
        let data = self.query("query { teams(first: 100) { nodes { id key } } }", "{}").await?;
        let teams = arr(&data, "teams/nodes");
        let found = if key.is_empty() { teams.first() } else { teams.iter().find(|t| s(t, "key").eq_ignore_ascii_case(key)) };
        found.map(|t| s(t, "id")).ok_or_else(|| ForgeError::NotFound(format!("Linear has no team {key}.")))
    }

    /// The id of `@me` or a person by name or email.
    async fn user_id(&self, name: &str) -> Result<String, ForgeError> {
        let name = name.trim().trim_start_matches('@');
        if name == "me" {
            let data = self.query("query { viewer { id } }", "{}").await?;
            return Ok(s(&data, "viewer/id"));
        }
        let data = self.query("query { users(first: 250) { nodes { id name displayName email } } }", "{}").await?;
        arr(&data, "users/nodes")
            .iter()
            .find(|u| [s(u, "name"), s(u, "displayName"), s(u, "email")].iter().any(|n| n.eq_ignore_ascii_case(name)))
            .map(|u| s(u, "id"))
            .ok_or_else(|| ForgeError::NotFound(format!("Linear has nobody called {name}.")))
    }

    /// Label ids by name in the issue's team (and the workspace's).
    async fn label_ids(&self, names: &[String]) -> Result<Vec<String>, ForgeError> {
        let data = self.query("query { issueLabels(first: 250) { nodes { id name } } }", "{}").await?;
        let labels = arr(&data, "issueLabels/nodes");
        names
            .iter()
            .map(|n| {
                labels
                    .iter()
                    .find(|l| s(l, "name").eq_ignore_ascii_case(n.trim()))
                    .map(|l| s(l, "id"))
                    .ok_or_else(|| ForgeError::NotFound(format!("Linear has no label {n}.")))
            })
            .collect()
    }

    async fn query(&self, query: &str, variables: &str) -> Result<Value, ForgeError> {
        let body = format!("{{\"query\":{},\"variables\":{variables}}}", json::quote(query));
        // Personal keys go bare; OAuth tokens as bearer tokens.
        let auth = if self.api_key.starts_with("lin_oauth_") { format!("Bearer {}", self.api_key) } else { self.api_key.clone() };
        let headers = [("authorization", auth), ("content-type", "application/json".to_owned())];
        let response = http::send("POST", &self.endpoint, &headers, Some(body.into_bytes())).await?;
        let v = json::parse(&response.body, "Linear's answer").map_err(|e| match response.status {
            200 => e,
            status => ForgeError::Failed(format!("Linear answered HTTP {status}.")),
        })?;
        if let Some(error) = arr(&v, "errors").first() {
            return Err(classify(&s(error, "extensions/code"), &s(error, "message"), response.retry_after));
        }
        match response.status {
            200 => json::at(&v, "data").cloned().ok_or_else(|| ForgeError::Parse("Linear sent no data.".into())),
            401 | 403 => Err(classify("AUTHENTICATION_ERROR", "", None)),
            429 => Err(classify("RATELIMITED", "", response.retry_after)),
            status => Err(ForgeError::Failed(format!("Linear answered HTTP {status}."))),
        }
    }
}

impl IssueTracker for Linear {
    fn kind(&self) -> TrackerKind {
        TrackerKind::Linear
    }

    fn issues(&self, query: &IssueQuery) -> BoxFuture<'_, Vec<Issue>> {
        let query = query.clone();
        let term = query.text.trim().to_owned();
        Box::pin(async move {
            let limit = super::limit_or_page(query.limit).min(250);
            let filtered = !self.team.is_empty() || query.state != IssueStateFilter::Open || !query.labels.is_empty() || !query.assignee.is_empty();
            if filtered && term.is_empty() {
                let mut filter = Vec::new();
                if !self.team.is_empty() {
                    filter.push(format!("team: {{ key: {{ eq: {} }} }}", json::quote(&self.team)));
                }
                match query.state {
                    IssueStateFilter::Open => filter.push("state: { type: { nin: [\"completed\", \"canceled\"] } }".into()),
                    IssueStateFilter::Closed => filter.push("state: { type: { in: [\"completed\", \"canceled\"] } }".into()),
                    IssueStateFilter::All => {}
                }
                if !query.labels.is_empty() {
                    let names: Vec<String> = query.labels.iter().map(|l| json::quote(l)).collect();
                    filter.push(format!("labels: {{ name: {{ in: [{}] }} }}", names.join(", ")));
                }
                match query.assignee.as_str() {
                    "" => {}
                    "@me" => filter.push("assignee: { isMe: { eq: true } }".into()),
                    name => filter.push(format!("assignee: {{ displayName: {{ eqIgnoreCase: {} }} }}", json::quote(name.trim_start_matches('@')))),
                }
                let q = format!(
                    "query {{ issues(first: {limit}, orderBy: updatedAt, filter: {{ {} }}) {{ nodes {{ {ISSUE_FIELDS} }} }} }}",
                    filter.join(", ")
                );
                let data = self.query(&q, "{}").await?;
                return Ok(parse_issues(arr(&data, "issues/nodes")));
            }
            if term.is_empty() {
                let q = format!(
                    "query {{ viewer {{ assignedIssues(first: 50, orderBy: updatedAt, \
                     filter: {{ state: {{ type: {{ nin: [\"completed\", \"canceled\"] }} }} }}) {{ nodes {{ {ISSUE_FIELDS} }} }} }} }}"
                );
                let data = self.query(&q, "{}").await?;
                Ok(parse_issues(arr(&data, "viewer/assignedIssues/nodes")))
            } else {
                let q = format!("query($term: String!) {{ searchIssues(term: $term, first: 50) {{ nodes {{ {ISSUE_FIELDS} }} }} }}");
                let data = self.query(&q, &format!("{{\"term\":{}}}", json::quote(&term))).await?;
                Ok(parse_issues(arr(&data, "searchIssues/nodes")))
            }
        })
    }

    fn issue(&self, key: &str) -> BoxFuture<'_, IssueDetail> {
        let key = key.trim().to_owned();
        Box::pin(async move {
            let q = format!(
                "query($id: String!) {{ issue(id: $id) {{ {ISSUE_FIELDS} description \
                 comments(first: 100) {{ nodes {{ id body createdAt user {{ displayName name isMe }} \
                 reactions {{ emoji user {{ isMe }} }} }} }} \
                 team {{ states {{ nodes {{ name type position }} }} }} \
                 attachments {{ nodes {{ url title sourceType }} }} \
                 history(first: 50) {{ nodes {{ createdAt actor {{ displayName name }} fromState {{ name }} toState {{ name }} \
                 toAssignee {{ displayName name }} fromAssignee {{ displayName name }} fromTitle toTitle \
                 addedLabels {{ name }} removedLabels {{ name }} }} }} }} }}"
            );
            let data = self.query(&q, &format!("{{\"id\":{}}}", json::quote(&key))).await?;
            let issue = json::at(&data, "issue").ok_or_else(|| ForgeError::NotFound(format!("Linear has no issue {key}.")))?;
            Ok(parse_detail(issue))
        })
    }

    fn edit(&self, key: &str, edit: IssueEdit) -> BoxFuture<'_, ()> {
        let key = key.trim().to_owned();
        Box::pin(async move {
            match edit {
                IssueEdit::Comment { body } | IssueEdit::InternalNote { body } => {
                    let (id, _, _) = self.issue_ids(&key).await?;
                    let q = "mutation($input: CommentCreateInput!) { commentCreate(input: $input) { success } }";
                    let vars = format!("{{\"input\":{{\"issueId\":{},\"body\":{}}}}}", json::quote(&id), json::quote(&body));
                    self.mutate(q, &vars, "commentCreate").await.map(drop)
                }
                IssueEdit::EditComment { id, body } => {
                    let q = "mutation($id: String!, $input: CommentUpdateInput!) { commentUpdate(id: $id, input: $input) { success } }";
                    let vars = format!("{{\"id\":{},\"input\":{{\"body\":{}}}}}", json::quote(&id), json::quote(&body));
                    self.mutate(q, &vars, "commentUpdate").await.map(drop)
                }
                IssueEdit::ReactComment { id, reaction } => {
                    let q = "mutation($input: ReactionCreateInput!) { reactionCreate(input: $input) { success } }";
                    let vars = format!("{{\"input\":{{\"commentId\":{},\"emoji\":{}}}}}", json::quote(&id), json::quote(reaction.gitlab()));
                    self.mutate(q, &vars, "reactionCreate").await.map(drop)
                }
                IssueEdit::React { reaction } => {
                    let (id, _, _) = self.issue_ids(&key).await?;
                    let q = "mutation($input: ReactionCreateInput!) { reactionCreate(input: $input) { success } }";
                    let vars = format!("{{\"input\":{{\"issueId\":{},\"emoji\":{}}}}}", json::quote(&id), json::quote(reaction.gitlab()));
                    self.mutate(q, &vars, "reactionCreate").await.map(drop)
                }
                IssueEdit::Describe { title, body } => {
                    let (id, _, _) = self.issue_ids(&key).await?;
                    self.update(&id, &format!("{{\"title\":{},\"description\":{}}}", json::quote(title.trim()), json::quote(&body))).await
                }
                IssueEdit::Transition { to } => {
                    let (id, _, states) = self.issue_ids(&key).await?;
                    let state = states.iter().find(|(_, name, _)| name.eq_ignore_ascii_case(to.trim()));
                    let state = state.ok_or_else(|| ForgeError::NotFound(format!("The issue’s team has no state “{to}”.")))?;
                    self.update(&id, &format!("{{\"stateId\":{}}}", json::quote(&state.0))).await
                }
                IssueEdit::Close | IssueEdit::Reopen => {
                    let (id, _, states) = self.issue_ids(&key).await?;
                    let want = if matches!(edit, IssueEdit::Close) { ["completed"] } else { ["unstarted"] };
                    let state = states.iter().find(|(_, _, kind)| want.contains(&kind.as_str())).or_else(|| states.iter().find(|(_, _, k)| k == "backlog"));
                    let state = state.ok_or_else(|| ForgeError::NotFound("The issue’s team has no state for that.".into()))?;
                    self.update(&id, &format!("{{\"stateId\":{}}}", json::quote(&state.0))).await
                }
                IssueEdit::Assignees { add, remove } => {
                    let (id, _, _) = self.issue_ids(&key).await?;
                    let input = match add.first() {
                        Some(name) => format!("{{\"assigneeId\":{}}}", json::quote(&self.user_id(name).await?)),
                        None if !remove.is_empty() => "{\"assigneeId\":null}".to_owned(),
                        None => return Ok(()),
                    };
                    self.update(&id, &input).await
                }
                IssueEdit::Labels { add, remove } => {
                    let (id, _, _) = self.issue_ids(&key).await?;
                    let add = self.label_ids(&add).await?;
                    let remove = self.label_ids(&remove).await?;
                    let list = |ids: &[String]| ids.iter().map(|i| json::quote(i)).collect::<Vec<_>>().join(",");
                    self.update(&id, &format!("{{\"addedLabelIds\":[{}],\"removedLabelIds\":[{}]}}", list(&add), list(&remove))).await
                }
            }
        })
    }

    fn create(&self, issue: NewIssue) -> BoxFuture<'_, (String, String)> {
        Box::pin(async move {
            let team = self.team_id(if issue.team.is_empty() { &self.team } else { &issue.team }).await?;
            let mut input = format!("\"teamId\":{},\"title\":{},\"description\":{}", json::quote(&team), json::quote(&issue.title), json::quote(&issue.body));
            if let Some(name) = issue.assignees.first() {
                input.push_str(&format!(",\"assigneeId\":{}", json::quote(&self.user_id(name).await?)));
            }
            if !issue.labels.is_empty() {
                let ids: Vec<String> = self.label_ids(&issue.labels).await?.iter().map(|i| json::quote(i)).collect();
                input.push_str(&format!(",\"labelIds\":[{}]", ids.join(",")));
            }
            let q = "mutation($input: IssueCreateInput!) { issueCreate(input: $input) { success issue { identifier url } } }";
            let data = self.mutate(q, &format!("{{\"input\":{{{input}}}}}"), "issueCreate").await?;
            Ok((s(&data, "issueCreate/issue/identifier"), s(&data, "issueCreate/issue/url")))
        })
    }

    fn teams(&self) -> BoxFuture<'_, Vec<PickerItem>> {
        Box::pin(async move {
            let data = self.query("query { teams(first: 100) { nodes { key name } } }", "{}").await?;
            Ok(arr(&data, "teams/nodes").iter().map(|t| PickerItem { name: s(t, "key"), detail: s(t, "name"), color: String::new() }).collect())
        })
    }
}

pub(crate) fn classify(code: &str, message: &str, retry_after: Option<u64>) -> ForgeError {
    match code {
        "AUTHENTICATION_ERROR" | "FORBIDDEN" => ForgeError::TrackerAuth {
            tracker: TrackerKind::Linear,
            fix: "Linear rejected the API key. Create one in Linear › Settings › Security & access, then paste it in \
                  Orbit › Settings › Integrations."
                .into(),
        },
        "RATELIMITED" => ForgeError::RateLimited {
            host: "api.linear.app".into(),
            reset_ms: retry_after.map(|s| orbit_proto::now_ms() + s * 1000).unwrap_or(0),
        },
        "ENTITY_NOT_FOUND" | "INVALID_INPUT" if message.to_ascii_lowercase().contains("not found") => {
            ForgeError::NotFound(message.to_owned())
        }
        _ => ForgeError::Failed(if message.is_empty() { format!("Linear failed ({code}).") } else { format!("Linear: {message}") }),
    }
}

fn person(v: &Value, path: &str) -> String {
    let display = s(v, &format!("{path}/displayName"));
    if display.is_empty() { s(v, &format!("{path}/name")) } else { display }
}

pub(crate) fn parse_issue(v: &Value) -> Issue {
    let state = match s(v, "state/type").as_str() {
        "started" => IssueState::Started,
        "completed" | "canceled" => IssueState::Closed,
        _ => IssueState::Open,
    };
    Issue {
        tracker: TrackerKind::Linear,
        key: s(v, "identifier"),
        title: s(v, "title"),
        state,
        status: s(v, "state/name"),
        author: person(v, "creator"),
        assignee: Some(person(v, "assignee")).filter(|a| !a.is_empty()),
        labels: arr(v, "labels/nodes").iter().map(|l| s(l, "name")).filter(|n| !n.is_empty()).collect(),
        url: s(v, "url"),
        updated_ms: time(v, "updatedAt"),
        comments: arr(v, "comments/nodes").len() as u32,
        branch: json::opt_s(v, "branchName"),
    }
}

pub(crate) fn parse_issues(nodes: &[Value]) -> Vec<Issue> {
    nodes.iter().map(parse_issue).collect()
}

pub(crate) fn parse_detail(v: &Value) -> IssueDetail {
    let comments = arr(v, "comments/nodes")
        .iter()
        .map(|c| Comment {
            author: person(c, "user"),
            body: s(c, "body"),
            created_ms: time(c, "createdAt"),
            path: None,
            line: None,
            id: s(c, "id"),
            reactions: Reaction::ALL
                .into_iter()
                .filter_map(|r| {
                    let mine = arr(c, "reactions").iter().filter(|x| s(x, "emoji") == r.gitlab()).collect::<Vec<_>>();
                    (!mine.is_empty()).then(|| ReactionCount {
                        reaction: r,
                        count: mine.len() as u32,
                        mine: mine.iter().any(|x| json::b(x, "user/isMe")),
                    })
                })
                .collect(),
            editable: json::b(c, "user/isMe"),
            internal: false,
            anchor: String::new(),
        })
        .collect::<Vec<_>>();
    let mut comments = comments;
    comments.sort_by_key(|c| c.created_ms);
    let mut issue = parse_issue(v);
    issue.comments = comments.len() as u32;
    let mut states: Vec<&Value> = arr(v, "team/states/nodes").iter().collect();
    states.sort_by(|a, b| {
        let pos = |x: &Value| json::at(x, "position").and_then(|p| p.as_f64()).unwrap_or(0.0);
        pos(a).partial_cmp(&pos(b)).unwrap_or(std::cmp::Ordering::Equal)
    });
    let transitions = states.iter().map(|st| s(st, "name")).filter(|n| !n.is_empty() && *n != issue.status).collect();
    let mut events = Vec::new();
    for h in arr(v, "history/nodes") {
        let actor = person(h, "actor");
        let at_ms = time(h, "createdAt");
        let mut push = |kind, subject: String| events.push(IssueEvent { kind, actor: actor.clone(), subject, at_ms });
        if json::at(h, "toState").is_some() {
            push(IssueEventKind::Moved, s(h, "toState/name"));
        }
        if json::at(h, "toAssignee").is_some() {
            push(IssueEventKind::Assigned, person(h, "toAssignee"));
        } else if json::at(h, "fromAssignee").is_some() {
            push(IssueEventKind::Unassigned, person(h, "fromAssignee"));
        }
        if let Some(title) = json::opt_s(h, "toTitle") {
            push(IssueEventKind::Renamed, title);
        }
        for l in arr(h, "addedLabels") {
            push(IssueEventKind::Labeled, s(l, "name"));
        }
        for l in arr(h, "removedLabels") {
            push(IssueEventKind::Unlabeled, s(l, "name"));
        }
    }
    events.sort_by_key(|e| e.at_ms);
    let linked = arr(v, "attachments/nodes")
        .iter()
        .filter(|a| s(a, "sourceType").contains("github") || s(a, "url").contains("/pull/") || s(a, "url").contains("/merge_requests/"))
        .map(|a| {
            let url = s(a, "url");
            LinkedPullRequest {
                number: url.trim_end_matches('/').rsplit('/').next().and_then(|n| n.parse().ok()).unwrap_or(0),
                title: s(a, "title"),
                url,
                ..Default::default()
            }
        })
        .collect();
    let assignees = issue.assignee.iter().cloned().collect();
    IssueDetail { issue, body: s(v, "description"), comments, events, linked, assignees, transitions, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/forge/{name}", env!("CARGO_MANIFEST_DIR"));
        json::parse(&std::fs::read(path).unwrap(), name).unwrap()
    }

    #[test]
    fn assigned_issues_parse() {
        let v = fixture("linear_assigned.json");
        let issues = parse_issues(arr(&v, "data/viewer/assignedIssues/nodes"));
        assert_eq!(issues.len(), 2);
        let first = &issues[0];
        assert_eq!(first.key, "ENG-123");
        assert_eq!(first.state, IssueState::Started);
        assert_eq!(first.status, "In Progress");
        assert_eq!(first.assignee.as_deref(), Some("Alice"));
        assert_eq!(first.branch.as_deref(), Some("alice/eng-123-crash-on-empty-workspace"));
        assert_eq!(first.labels, vec!["Bug".to_owned()]);
        assert_eq!(issues[1].state, IssueState::Open);
        assert_eq!(issues[1].assignee, None);
    }

    #[test]
    fn an_issue_with_comments_parses() {
        let v = fixture("linear_issue.json");
        let d = parse_detail(json::at(&v, "data/issue").unwrap());
        assert_eq!(d.issue.key, "ENG-123");
        assert!(d.body.starts_with("Opening an empty workspace"));
        assert_eq!(d.comments.len(), 2);
        assert_eq!(d.comments[0].author, "Bob");
        assert!(d.comments[0].created_ms < d.comments[1].created_ms);
    }

    #[test]
    fn errors_name_the_fix() {
        let v = fixture("linear_auth_error.json");
        let e = arr(&v, "errors").first().unwrap();
        let err = classify(&s(e, "extensions/code"), &s(e, "message"), None);
        assert!(matches!(err, ForgeError::TrackerAuth { tracker: TrackerKind::Linear, .. }));
        assert!(matches!(classify("RATELIMITED", "", Some(30)), ForgeError::RateLimited { reset_ms, .. } if reset_ms > 0));
    }
}
