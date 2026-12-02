//! Jira through its REST API: Cloud with an email and API token (v3, Basic
//! authentication), Server and Data Center with a personal access token
//! (v2, bearer).

use orbit_proto::*;
use sonic_rs::{JsonValueTrait as _, Value};

use super::json::{self, arr, s, time, u};
use super::{BoxFuture, ForgeError, IssueTracker, http};

const FIELDS: &str = "summary,status,assignee,reporter,labels,updated,comment";
const ASSIGNED: &str = "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC";

pub(crate) struct Jira {
    /// `https://acme.atlassian.net`, no trailing slash.
    pub site: String,
    pub email: String,
    pub token: String,
    /// The project key the Orbit project is bound to; empty for every
    /// project.
    pub project: String,
}

impl Jira {
    fn cloud(&self) -> bool {
        !self.email.is_empty()
    }

    fn api(&self) -> &'static str {
        if self.cloud() { "rest/api/3" } else { "rest/api/2" }
    }

    async fn get(&self, path: &str, what: &str) -> Result<Value, ForgeError> {
        self.send("GET", path, None, what).await
    }

    /// Sends a request; an empty answer (204) reads as null.
    async fn send(&self, method: &str, path: &str, body: Option<String>, what: &str) -> Result<Value, ForgeError> {
        let auth = if self.cloud() {
            format!("Basic {}", http::base64(&format!("{}:{}", self.email, self.token)))
        } else {
            format!("Bearer {}", self.token)
        };
        let url = format!("{}/{path}", self.site);
        let mut headers = vec![("authorization", auth), ("accept", "application/json".to_owned())];
        if body.is_some() {
            headers.push(("content-type", "application/json".to_owned()));
        }
        let response = http::send(method, &url, &headers, body.map(String::into_bytes)).await?;
        match response.status {
            200 | 201 if !response.body.is_empty() => json::parse(&response.body, what),
            200..=299 => Ok(Value::default()),
            401 | 403 => Err(ForgeError::TrackerAuth {
                tracker: TrackerKind::Jira,
                fix: if self.cloud() {
                    "Jira rejected the email and API token. Create a token at id.atlassian.com › Security › API tokens, \
                     then update Orbit › Settings › Integrations."
                        .into()
                } else {
                    "Jira rejected the personal access token. Create one in Jira › Profile › Personal access tokens, then \
                     update Orbit › Settings › Integrations."
                        .into()
                },
            }),
            404 => Err(ForgeError::NotFound(error_text(&response.body).unwrap_or_else(|| format!("Jira has no {what} here.")))),
            429 => Err(ForgeError::RateLimited {
                host: self.site.clone(),
                reset_ms: response.retry_after.map(|s| now_ms() + s * 1000).unwrap_or(0),
            }),
            status => Err(ForgeError::Failed(match error_text(&response.body) {
                Some(text) => format!("Jira: {text}"),
                None => format!("Jira answered HTTP {status}."),
            })),
        }
    }

    fn search_path(&self, jql: &str) -> String {
        let jql = super::gitlab::encode(jql);
        if self.cloud() {
            format!("{}/search/jql?jql={jql}&fields={FIELDS}&maxResults=50", self.api())
        } else {
            format!("{}/search?jql={jql}&fields={FIELDS}&maxResults=50", self.api())
        }
    }
}

impl IssueTracker for Jira {
    fn kind(&self) -> TrackerKind {
        TrackerKind::Jira
    }

    fn issues(&self, query: &IssueQuery) -> BoxFuture<'_, Vec<Issue>> {
        let jql = jql_query(query, &self.project);
        let limit = super::limit_or_page(query.limit).min(100);
        Box::pin(async move {
            let path = self.search_path(&jql).replace("maxResults=50", &format!("maxResults={limit}"));
            let v = self.get(&path, "issues").await?;
            Ok(arr(&v, "issues").iter().map(|i| parse_issue(i, &self.site)).collect())
        })
    }

    fn issue(&self, key: &str) -> BoxFuture<'_, IssueDetail> {
        let key = key.trim().to_owned();
        Box::pin(async move {
            let k = super::gitlab::encode(&key);
            let path = format!("{}/issue/{k}?fields={FIELDS},description&expand=changelog", self.api());
            let transitions = format!("{}/issue/{k}/transitions", self.api());
            let desk = format!("rest/servicedeskapi/request/{k}");
            let (v, transitions, desk) =
                tokio::join!(self.get(&path, "issue"), self.get(&transitions, "transitions"), self.get(&desk, "request"));
            let mut detail = parse_detail(&v?, &self.site);
            if let Ok(t) = transitions {
                detail.transitions = arr(&t, "transitions").iter().map(|t| s(t, "name")).filter(|n| !n.is_empty()).collect();
            }
            detail.service_desk = desk.is_ok();
            Ok(detail)
        })
    }

    fn edit(&self, key: &str, edit: IssueEdit) -> BoxFuture<'_, ()> {
        let key = key.trim().to_owned();
        Box::pin(async move {
            let k = super::gitlab::encode(&key);
            let issue = format!("{}/issue/{k}", self.api());
            match edit {
                IssueEdit::Comment { body } => {
                    // A customer sees replies on a service desk request.
                    self.send("POST", &format!("{issue}/comment"), Some(self.comment_body(&body)), "comment").await.map(drop)
                }
                IssueEdit::InternalNote { body } => {
                    let payload = format!(r#"{{"body":{},"public":false}}"#, json::quote(&body));
                    self.send("POST", &format!("rest/servicedeskapi/request/{k}/comment"), Some(payload), "note").await.map(drop)
                }
                IssueEdit::EditComment { id, body } => {
                    self.send("PUT", &format!("{issue}/comment/{id}"), Some(self.comment_body(&body)), "comment").await.map(drop)
                }
                IssueEdit::Describe { title, body } => {
                    let payload = format!(r#"{{"fields":{{"summary":{},"description":{}}}}}"#, json::quote(title.trim()), self.rich(&body));
                    self.send("PUT", &issue, Some(payload), "issue").await.map(drop)
                }
                IssueEdit::Labels { add, remove } => {
                    let ops: Vec<String> = add
                        .iter()
                        .map(|l| format!(r#"{{"add":{}}}"#, json::quote(l.trim())))
                        .chain(remove.iter().map(|l| format!(r#"{{"remove":{}}}"#, json::quote(l.trim()))))
                        .collect();
                    let payload = format!(r#"{{"update":{{"labels":[{}]}}}}"#, ops.join(","));
                    self.send("PUT", &issue, Some(payload), "issue").await.map(drop)
                }
                IssueEdit::Assignees { add, remove } => {
                    let who = match add.first() {
                        Some(name) => format!(r#"{{"accountId":{}}}"#, json::quote(&self.account_id(name).await?)),
                        None if !remove.is_empty() => "null".to_owned(),
                        None => return Ok(()),
                    };
                    self.send("PUT", &format!("{issue}/assignee"), Some(who), "assignee").await.map(drop)
                }
                IssueEdit::Transition { to } => self.transition(&issue, |name, _| name.eq_ignore_ascii_case(to.trim())).await,
                IssueEdit::Close => self.transition(&issue, |_, category| category == "done").await,
                IssueEdit::Reopen => self.transition(&issue, |_, category| category != "done").await,
                IssueEdit::React { .. } | IssueEdit::ReactComment { .. } => {
                    Err(ForgeError::NotConfigured("Jira has no reactions.".into()))
                }
            }
        })
    }

    fn create(&self, issue: NewIssue) -> BoxFuture<'_, (String, String)> {
        Box::pin(async move {
            let project = if issue.team.is_empty() { self.project.clone() } else { issue.team.clone() };
            if project.is_empty() {
                return Err(ForgeError::NotConfigured("Pick a Jira project for the issue (bind one to the project in its settings).".into()));
            }
            let labels: Vec<String> = issue.labels.iter().map(|l| json::quote(l.trim())).collect();
            let assignee = match issue.assignees.first() {
                Some(name) => format!(r#","assignee":{{"accountId":{}}}"#, json::quote(&self.account_id(name).await?)),
                None => String::new(),
            };
            let payload = format!(
                r#"{{"fields":{{"project":{{"key":{}}},"summary":{},"description":{},"issuetype":{{"name":"Task"}},"labels":[{}]{assignee}}}}}"#,
                json::quote(&project),
                json::quote(&issue.title),
                self.rich(&issue.body),
                labels.join(",")
            );
            let v = self.send("POST", &format!("{}/issue", self.api()), Some(payload), "issue").await?;
            let key = s(&v, "key");
            Ok((key.clone(), format!("{}/browse/{key}", self.site)))
        })
    }

    fn teams(&self) -> BoxFuture<'_, Vec<PickerItem>> {
        Box::pin(async move {
            let path = if self.cloud() { format!("{}/project/search?maxResults=100", self.api()) } else { format!("{}/project", self.api()) };
            let v = self.get(&path, "projects").await?;
            let projects = if v.is_array() { json::items(&v) } else { arr(&v, "values") };
            Ok(projects.iter().map(|p| PickerItem { name: s(p, "key"), detail: s(p, "name"), color: String::new() }).collect())
        })
    }
}

impl Jira {
    /// A body as the API wants it: Atlassian Document Format on Cloud,
    /// wiki text on Server.
    fn rich(&self, text: &str) -> String {
        if !self.cloud() {
            return json::quote(text);
        }
        let paragraphs: Vec<String> = text
            .split("\n\n")
            .filter(|p| !p.trim().is_empty())
            .map(|p| format!(r#"{{"type":"paragraph","content":[{{"type":"text","text":{}}}]}}"#, json::quote(p.trim())))
            .collect();
        format!(r#"{{"type":"doc","version":1,"content":[{}]}}"#, paragraphs.join(","))
    }

    fn comment_body(&self, text: &str) -> String {
        format!(r#"{{"body":{}}}"#, self.rich(text))
    }

    /// The account id of `@me` or a person found by name or email.
    async fn account_id(&self, name: &str) -> Result<String, ForgeError> {
        let name = name.trim();
        if name == "@me" {
            let v = self.get(&format!("{}/myself", self.api()), "account").await?;
            return Ok(s(&v, "accountId"));
        }
        let v = self.get(&format!("{}/user/search?query={}", self.api(), super::gitlab::encode(name.trim_start_matches('@'))), "people").await?;
        json::items(&v).first().map(|p| s(p, "accountId")).filter(|id| !id.is_empty()).ok_or_else(|| ForgeError::NotFound(format!("Jira has nobody called {name}.")))
    }

    /// Runs the first transition whose name and target category match.
    async fn transition(&self, issue: &str, pick: impl Fn(&str, &str) -> bool) -> Result<(), ForgeError> {
        let v = self.get(&format!("{issue}/transitions"), "transitions").await?;
        let found = arr(&v, "transitions").iter().find(|t| pick(&s(t, "name"), &s(t, "to/statusCategory/key"))).map(|t| s(t, "id"));
        let id = found.ok_or_else(|| ForgeError::NotConfigured("Jira’s workflow has no such step from here.".into()))?;
        let payload = format!(r#"{{"transition":{{"id":{}}}}}"#, json::quote(&id));
        self.send("POST", &format!("{issue}/transitions"), Some(payload), "transition").await.map(drop)
    }
}

/// The JQL for a query: its text (see [`jql_for`]), state, labels, people
/// and the bound project.
pub(crate) fn jql_query(query: &IssueQuery, project: &str) -> String {
    let base = jql_for(&query.text);
    let (cond, order) = match base.split_once(" ORDER BY ") {
        Some((c, o)) => (c.to_owned(), format!(" ORDER BY {o}")),
        None => (base, String::new()),
    };
    let mut parts = vec![cond];
    if !project.is_empty() {
        parts.push(format!("project = \"{project}\""));
    }
    match query.state {
        IssueStateFilter::Closed => parts.push("statusCategory = Done".into()),
        IssueStateFilter::All => parts.retain(|p| p != "assignee = currentUser() AND statusCategory != Done"),
        IssueStateFilter::Open => {}
    }
    for label in &query.labels {
        parts.push(format!("labels = \"{}\"", label.replace('"', "")));
    }
    match query.assignee.as_str() {
        "" => {}
        "@me" => parts.push("assignee = currentUser()".into()),
        name => parts.push(format!("assignee = \"{}\"", name.replace('"', ""))),
    }
    // A bound project lists its open work, not only the user's.
    if !project.is_empty() && query.text.is_empty() && query.assignee.is_empty() && query.state == IssueStateFilter::Open {
        parts.retain(|p| p != "assignee = currentUser() AND statusCategory != Done");
        parts.push("statusCategory != Done".into());
    }
    parts.retain(|p| !p.is_empty());
    format!("{}{}", parts.join(" AND "), if order.is_empty() { " ORDER BY updated DESC".to_owned() } else { order })
}

/// The JQL for a search box: assigned and open by default, a key lookup for
/// `ABC-123`, else a text search.
pub(crate) fn jql_for(query: &str) -> String {
    let q = query.trim();
    if q.is_empty() {
        return ASSIGNED.into();
    }
    let looks_like_key = q.split_once('-').is_some_and(|(project, n)| {
        !project.is_empty()
            && project.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && project.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && !n.is_empty()
            && n.chars().all(|c| c.is_ascii_digit())
    });
    if looks_like_key {
        return format!("key = {}", q.to_ascii_uppercase());
    }
    let escaped = q.replace('\\', "\\\\").replace('"', "\\\"");
    format!("text ~ \"{escaped}\" ORDER BY updated DESC")
}

fn error_text(body: &[u8]) -> Option<String> {
    let v: Value = sonic_rs::from_slice(body).ok()?;
    let messages: Vec<String> = arr(&v, "errorMessages").iter().filter_map(|m| m.as_str().map(str::to_owned)).collect();
    (!messages.is_empty()).then(|| messages.join(" "))
}

pub(crate) fn parse_issue(v: &Value, site: &str) -> Issue {
    let key = s(v, "key");
    let state = match s(v, "fields/status/statusCategory/key").as_str() {
        "done" => IssueState::Closed,
        "indeterminate" => IssueState::Started,
        _ => IssueState::Open,
    };
    Issue {
        tracker: TrackerKind::Jira,
        title: s(v, "fields/summary"),
        state,
        status: s(v, "fields/status/name"),
        author: s(v, "fields/reporter/displayName"),
        assignee: json::opt_s(v, "fields/assignee/displayName"),
        labels: arr(v, "fields/labels").iter().filter_map(|l| l.as_str().map(str::to_owned)).collect(),
        url: format!("{site}/browse/{key}"),
        updated_ms: time(v, "fields/updated"),
        comments: u(v, "fields/comment/total") as u32,
        branch: None,
        key,
    }
}

pub(crate) fn parse_detail(v: &Value, site: &str) -> IssueDetail {
    let issue = parse_issue(v, site);
    let body = json::at(v, "fields/description").map(rich_text).unwrap_or_default();
    let mut comments: Vec<Comment> = arr(v, "fields/comment/comments")
        .iter()
        .map(|c| Comment {
            author: s(c, "author/displayName"),
            body: json::at(c, "body").map(rich_text).unwrap_or_default(),
            created_ms: time(c, "created"),
            path: None,
            line: None,
            id: s(c, "id"),
            reactions: Vec::new(),
            editable: true,
            internal: arr(c, "properties").iter().any(|p| s(p, "key") == "sd.public.comment" && json::b(p, "value/internal")),
            anchor: String::new(),
        })
        .collect();
    comments.sort_by_key(|c| c.created_ms);
    let mut events = Vec::new();
    for history in arr(v, "changelog/histories") {
        let actor = s(history, "author/displayName");
        let at_ms = time(history, "created");
        for item in arr(history, "items") {
            let (kind, subject) = match s(item, "field").as_str() {
                "status" => (IssueEventKind::Moved, s(item, "toString")),
                "assignee" if json::opt_s(item, "toString").is_some() => (IssueEventKind::Assigned, s(item, "toString")),
                "assignee" => (IssueEventKind::Unassigned, s(item, "fromString")),
                "summary" => (IssueEventKind::Renamed, s(item, "toString")),
                "labels" => (IssueEventKind::Labeled, s(item, "toString")),
                _ => continue,
            };
            events.push(IssueEvent { kind, actor: actor.clone(), subject, at_ms });
        }
    }
    events.sort_by_key(|e| e.at_ms);
    let assignees = issue.assignee.iter().cloned().collect();
    IssueDetail { issue, body, comments, events, assignees, ..Default::default() }
}

/// Jira v2 sends wiki text as a string; v3 sends Atlassian Document Format,
/// which becomes Markdown here.
pub(crate) fn rich_text(v: &Value) -> String {
    if let Some(text) = v.as_str() {
        return text.to_owned();
    }
    let mut out = String::new();
    adf_blocks(arr(v, "content"), &mut out, "");
    out.trim_end().to_owned()
}

fn adf_blocks(nodes: &[Value], out: &mut String, indent: &str) {
    for node in nodes {
        let content = arr(node, "content");
        match s(node, "type").as_str() {
            "paragraph" => {
                out.push_str(indent);
                adf_inline(content, out);
                out.push_str("\n\n");
            }
            "heading" => {
                let level = u(node, "attrs/level").clamp(1, 6) as usize;
                out.push_str(&"#".repeat(level));
                out.push(' ');
                adf_inline(content, out);
                out.push_str("\n\n");
            }
            "bulletList" | "orderedList" => {
                let ordered = s(node, "type") == "orderedList";
                for (i, item) in content.iter().enumerate() {
                    let marker = if ordered { format!("{}. ", i + 1) } else { "- ".to_owned() };
                    let mut inner = String::new();
                    adf_blocks(arr(item, "content"), &mut inner, "");
                    let inner = inner.trim_end();
                    let continuation = format!("\n{indent}  ");
                    out.push_str(indent);
                    out.push_str(&marker);
                    out.push_str(&inner.replace("\n\n", "\n").replace('\n', &continuation));
                    out.push('\n');
                }
                out.push('\n');
            }
            "codeBlock" => {
                out.push_str("```");
                out.push_str(&s(node, "attrs/language"));
                out.push('\n');
                adf_inline(content, out);
                out.push_str("\n```\n\n");
            }
            "blockquote" => {
                let mut inner = String::new();
                adf_blocks(content, &mut inner, "");
                for line in inner.trim_end().lines() {
                    out.push_str("> ");
                    out.push_str(line);
                    out.push('\n');
                }
                out.push('\n');
            }
            "rule" => out.push_str("---\n\n"),
            "panel" | "expand" | "nestedExpand" | "layoutSection" | "layoutColumn" | "tableCell" | "tableHeader" => {
                adf_blocks(content, out, indent)
            }
            "table" | "tableRow" => adf_blocks(content, out, indent),
            "mediaSingle" | "mediaGroup" => out.push_str("[attachment]\n\n"),
            _ => {
                adf_inline(content, out);
                if !content.is_empty() {
                    out.push_str("\n\n");
                }
            }
        }
    }
}

fn adf_inline(nodes: &[Value], out: &mut String) {
    for node in nodes {
        match s(node, "type").as_str() {
            "text" => {
                let mut text = s(node, "text");
                for mark in arr(node, "marks") {
                    text = match s(mark, "type").as_str() {
                        "strong" => format!("**{text}**"),
                        "em" => format!("_{text}_"),
                        "code" => format!("`{text}`"),
                        "strike" => format!("~~{text}~~"),
                        "link" => format!("[{text}]({})", s(mark, "attrs/href")),
                        _ => text,
                    };
                }
                out.push_str(&text);
            }
            "hardBreak" => out.push('\n'),
            "mention" => out.push_str(&s(node, "attrs/text")),
            "emoji" => out.push_str(&s(node, "attrs/text")),
            "inlineCard" | "blockCard" => out.push_str(&s(node, "attrs/url")),
            _ => adf_inline(arr(node, "content"), out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/forge/{name}", env!("CARGO_MANIFEST_DIR"));
        json::parse(&std::fs::read(path).unwrap(), name).unwrap()
    }

    const SITE: &str = "https://acme.atlassian.net";

    #[test]
    fn a_cloud_search_parses() {
        let v = fixture("jira_search.json");
        let issues: Vec<Issue> = arr(&v, "issues").iter().map(|i| parse_issue(i, SITE)).collect();
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].key, "PROJ-7");
        assert_eq!(issues[0].state, IssueState::Started);
        assert_eq!(issues[0].status, "In Progress");
        assert_eq!(issues[0].url, "https://acme.atlassian.net/browse/PROJ-7");
        assert_eq!(issues[0].assignee.as_deref(), Some("Alice Doe"));
        assert_eq!(issues[0].comments, 2);
        assert_eq!(issues[0].updated_ms, 1_764_000_000_000);
        assert_eq!(issues[1].state, IssueState::Open);
        assert_eq!(issues[1].assignee, None);
    }

    #[test]
    fn an_issue_in_document_format_becomes_markdown() {
        let d = parse_detail(&fixture("jira_issue.json"), SITE);
        assert_eq!(d.issue.key, "PROJ-7");
        assert_eq!(
            d.body,
            "## Steps\n\n1. Open **Settings**\n2. Press `Save`\n\nSee [the log](https://example.com/log).\n\n```rust\nlet x = 1;\n```"
        );
        assert_eq!(d.comments.len(), 2);
        assert_eq!(d.comments[0].body, "First look: it is the cache.");
        assert_eq!(d.comments[1].author, "Bob");
    }

    #[test]
    fn server_wiki_text_passes_through() {
        let v: Value = sonic_rs::from_str(r#"{"key":"OPS-1","fields":{"summary":"x","description":"h1. Title\n* item"}}"#).unwrap();
        assert_eq!(parse_detail(&v, SITE).body, "h1. Title\n* item");
    }

    #[test]
    fn search_text_becomes_jql() {
        assert_eq!(jql_for(""), ASSIGNED);
        assert_eq!(jql_for("proj-12"), "key = PROJ-12");
        assert_eq!(jql_for("login \"fails\""), "text ~ \"login \\\"fails\\\"\" ORDER BY updated DESC");
        assert_eq!(jql_for("2-fa"), "text ~ \"2-fa\" ORDER BY updated DESC");
    }
}
