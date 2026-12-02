//! Webhook triggers: signature checks, filters, `{{body.x}}` templates and
//! the keys that deduplicate and coalesce deliveries. Pure functions; the
//! engine side (the delivery log, held runs) is `engine/automations.rs`, and
//! the HTTP listener is [`listener`](super::listener).

use orbit_proto::{FilterOp, WebhookFilter, WebhookRequest, WebhookTrigger};
use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};

/// Larger bodies are refused.
pub const MAX_BODY: usize = 1024 * 1024;
/// How long a dedupe key is remembered.
pub const DEDUPE_MS: u64 = 7 * 24 * 3_600_000;
/// The coalescing window when the trigger doesn't set one.
pub const DEFAULT_COALESCE_SECONDS: u32 = 120;
/// The roots a webhook expression may start with.
const ROOTS: &[&str] = &["body", "headers", "query", "method", "path"];

/// A request with its body parsed once.
pub struct View<'a> {
    pub request: &'a WebhookRequest,
    body: Option<Value>,
    text: String,
}

/// What an expression resolves to.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Missing,
    One(String),
    /// A path through `[]`: one value per element (missing ones left out).
    Many(Vec<String>),
}

impl<'a> View<'a> {
    pub fn new(request: &'a WebhookRequest) -> Self {
        let text = String::from_utf8_lossy(&request.body).into_owned();
        let body = sonic_rs::from_slice::<Value>(&request.body).ok();
        Self { request, body, text }
    }

    /// `body.pull_request.title`, `body.labels[].name`, `body.items.0`,
    /// `headers.x-github-event`, `query.ref`, `method`, `path`, `body`.
    pub fn resolve(&self, expr: &str) -> Found {
        let expr = expr.trim();
        let (root, rest) = match expr.split_once('.') {
            Some((root, rest)) => (root, Some(rest)),
            None => (expr, None),
        };
        match (root, rest) {
            ("method", None) => Found::One(self.request.method.clone()),
            ("path", None) => Found::One(self.request.path.clone()),
            ("body", None) => match &self.body {
                Some(v) if v.is_str() => Found::One(v.as_str().unwrap_or_default().to_owned()),
                _ => Found::One(self.text.clone()),
            },
            ("headers", Some(name)) => {
                let name = name.to_ascii_lowercase();
                self.request
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&name))
                    .map_or(Found::Missing, |(_, v)| Found::One(v.clone()))
            }
            ("query", Some(name)) => self
                .request
                .query
                .split('&')
                .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
                .find(|(k, _)| percent_decode(k) == name)
                .map_or(Found::Missing, |(_, v)| Found::One(percent_decode(v))),
            ("body", Some(path)) => {
                let Some(body) = &self.body else { return Found::Missing };
                let segments: Vec<&str> = path.split('.').collect();
                let mut values = Vec::new();
                let many = walk(body, &segments, &mut values);
                match (many, values.len()) {
                    (true, _) => Found::Many(values),
                    (false, 0) => Found::Missing,
                    (false, _) => Found::One(values.remove(0)),
                }
            }
            _ => Found::Missing,
        }
    }
}

/// A dotted path (`steps.triage.labels[].name`, `items.0`) in a JSON
/// value.
pub fn lookup(value: &Value, path: &str) -> Found {
    let segments: Vec<&str> = path.trim().split('.').filter(|s| !s.is_empty()).collect();
    let mut values = Vec::new();
    let many = walk(value, &segments, &mut values);
    match (many, values.len()) {
        (true, _) => Found::Many(values),
        (false, 0) => Found::Missing,
        (false, _) => Found::One(values.remove(0)),
    }
}

/// Follows `segments` from `value`, pushing the scalars found. Returns
/// whether the path went through a `[]`.
fn walk(value: &Value, segments: &[&str], out: &mut Vec<String>) -> bool {
    let Some((first, rest)) = segments.split_first() else {
        if let Some(text) = scalar(value) {
            out.push(text);
        }
        return false;
    };
    let (key, each) = match first.strip_suffix("[]") {
        Some(key) => (key, true),
        None => (*first, false),
    };
    let next = if key.is_empty() {
        Some(value)
    } else if let Some(array) = value.as_array() {
        key.parse::<usize>().ok().and_then(|i| array.get(i))
    } else {
        value.get(key)
    };
    let Some(next) = next else { return each };
    if each {
        if let Some(array) = next.as_array() {
            for element in array.iter() {
                walk(element, rest, out);
            }
        }
        true
    } else {
        walk(next, rest, out)
    }
}

fn scalar(value: &Value) -> Option<String> {
    if value.is_null() {
        None
    } else if let Some(s) = value.as_str() {
        Some(s.to_owned())
    } else if let Some(b) = value.as_bool() {
        Some(b.to_string())
    } else if value.is_number() || value.is_array() || value.is_object() {
        Some(sonic_rs::to_string(value).unwrap_or_default())
    } else {
        None
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether `{{ expr }}` names a request value (other `{{` are literal braces
/// for the general template).
fn is_expression(expr: &str) -> bool {
    let root = expr.trim().split('.').next().unwrap_or_default();
    ROOTS.contains(&root) && !expr.trim().is_empty()
}

/// Fills `{{body.x}}` and the other request expressions. Missing values
/// become empty text and are listed. With `escape`, braces in the values
/// are doubled so the general `{name}` template that runs next leaves them
/// as they are.
pub fn render(template: &str, view: &View, escape: bool) -> (String, Vec<String>) {
    let mut out = String::with_capacity(template.len());
    let mut missing = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        let expr = &after[..end];
        if !is_expression(expr) {
            out.push_str(&rest[..start + 2]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..start]);
        let value = match view.resolve(expr) {
            Found::One(v) => v,
            Found::Many(v) if !v.is_empty() => v.join(", "),
            _ => {
                missing.push(expr.trim().to_owned());
                String::new()
            }
        };
        if escape {
            out.push_str(&value.replace('{', "{{").replace('}', "}}"));
        } else {
            out.push_str(&value);
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    (out, missing)
}

/// Whether a template uses request expressions.
pub fn uses_request(template: &str) -> bool {
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { return false };
        if is_expression(&after[..end]) {
            return true;
        }
        rest = &after[end + 2..];
    }
    false
}

/// The first filter the request fails, described; `None` when all match.
pub fn failed_filter(filters: &[WebhookFilter], view: &View) -> Option<String> {
    for (index, filter) in filters.iter().enumerate() {
        if !matches(filter, &view.resolve(&filter.path)) {
            return Some(format!("Filter {} ({}) didn't match.", index + 1, filter.path.trim()));
        }
    }
    None
}

fn matches(filter: &WebhookFilter, found: &Found) -> bool {
    let one = |text: &str| match filter.op {
        FilterOp::Equals => text == filter.value,
        FilterOp::NotEquals => text != filter.value,
        FilterOp::In => filter.value.split(',').any(|v| v.trim() == text),
        FilterOp::StartsWith => text.starts_with(&filter.value),
        FilterOp::Exists => true,
    };
    match found {
        Found::Missing => false,
        Found::One(text) => one(text),
        Found::Many(texts) => match filter.op {
            FilterOp::Exists => !texts.is_empty(),
            FilterOp::NotEquals => texts.iter().all(|t| *t != filter.value),
            _ => texts.iter().any(|t| one(t)),
        },
    }
}

/// Checks the HMAC-SHA256 signature of the body against the trigger's
/// secret. A trigger without a secret accepts every request.
pub fn signature_ok(trigger: &WebhookTrigger, request: &WebhookRequest) -> bool {
    if trigger.secret.is_empty() {
        return true;
    }
    let header = if trigger.signature_header.trim().is_empty() {
        "x-hub-signature-256".to_owned()
    } else {
        trigger.signature_header.trim().to_ascii_lowercase()
    };
    let Some((_, value)) = request.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(&header)) else { return false };
    let value = value.trim();
    let prefix = trigger.signature_prefix.as_str();
    if !value.to_ascii_lowercase().starts_with(&prefix.to_ascii_lowercase()) {
        return false;
    }
    let candidate = &value[prefix.len()..];
    let tag = if trigger.signature_base64 {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(candidate).ok()
    } else {
        hex_decode(candidate)
    };
    let Some(tag) = tag else { return false };
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, trigger.secret.as_bytes());
    ring::hmac::verify(&key, &request.body, &tag).is_ok()
}

/// The signature a sender would put in the header (for tests and the
/// editor's "Send a test delivery").
pub fn sign(secret: &str, body: &[u8]) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    ring::hmac::sign(&key, body).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

/// A short, stable hash of a rendered key; empty when the template is empty
/// or a value it needs is missing.
pub fn key(template: &str, view: &View) -> String {
    if template.trim().is_empty() {
        return String::new();
    }
    let (rendered, missing) = render(template, view, false);
    if !missing.is_empty() || rendered.trim().is_empty() {
        return String::new();
    }
    blake3::hash(rendered.as_bytes()).to_hex()[..32].to_owned()
}

/// A fresh, unguessable token for a hook's address.
pub fn new_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// `POST /hooks/…`, the body's size and its first characters, for the log.
pub fn summary(request: &WebhookRequest) -> String {
    let text = String::from_utf8_lossy(&request.body);
    let head: String = text.chars().filter(|c| !c.is_control()).take(80).collect();
    let size = request.body.len();
    let size = if size >= 1024 { format!("{:.1} KB", size as f64 / 1024.0) } else { format!("{size} B") };
    let path = request.path.rsplit_once('/').map(|(p, _)| format!("{p}/…")).unwrap_or_else(|| request.path.clone());
    format!("{} {} · {size} · {head}", request.method, path).trim().to_owned()
}

/// The request as one JSON value, to carry it in a pending run's variables.
pub fn encode(request: &WebhookRequest) -> String {
    let headers: Vec<[&str; 2]> = request.headers.iter().map(|(k, v)| [k.as_str(), v.as_str()]).collect();
    let value = sonic_rs::json!({
        "method": request.method.as_str(),
        "path": request.path.as_str(),
        "query": request.query.as_str(),
        "headers": headers,
        "body": String::from_utf8_lossy(&request.body).as_ref(),
    });
    sonic_rs::to_string(&value).unwrap_or_default()
}

/// Reads [`encode`]'s output back.
pub fn decode(text: &str) -> Option<WebhookRequest> {
    let value: Value = sonic_rs::from_str(text).ok()?;
    let str_of = |k: &str| value.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let headers = value
        .get("headers")
        .and_then(|h| h.as_array())
        .map(|h| {
            h.iter()
                .filter_map(|pair| {
                    let pair = pair.as_array()?;
                    Some((pair.first()?.as_str()?.to_owned(), pair.get(1)?.as_str()?.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(WebhookRequest {
        method: str_of("method"),
        path: str_of("path"),
        query: str_of("query"),
        headers,
        body: str_of("body").into_bytes(),
    })
}

/// Filters written as text: `body.action=opened`, `body.draft!=true`,
/// `headers.x-github-event^=pull`, `body.ref~main,dev` (one of),
/// `body.issue?` (exists); several separated by `;`.
pub fn parse_filters(text: &str) -> Result<Vec<WebhookFilter>, String> {
    let mut out = Vec::new();
    for part in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (path, op, value) = if let Some(path) = part.strip_suffix('?') {
            (path, FilterOp::Exists, "")
        } else if let Some((path, value)) = part.split_once("!=") {
            (path, FilterOp::NotEquals, value)
        } else if let Some((path, value)) = part.split_once("^=") {
            (path, FilterOp::StartsWith, value)
        } else if let Some((path, value)) = part.split_once('~') {
            (path, FilterOp::In, value)
        } else if let Some((path, value)) = part.split_once('=') {
            (path, FilterOp::Equals, value)
        } else {
            return Err(format!("“{part}” isn't a filter: write it as field=value."));
        };
        out.push(WebhookFilter { path: path.trim().into(), op, value: value.trim().into() });
    }
    Ok(out)
}

/// [`parse_filters`]' text for filters.
pub fn filters_text(filters: &[WebhookFilter]) -> String {
    let one = |f: &WebhookFilter| match f.op {
        FilterOp::Equals => format!("{}={}", f.path, f.value),
        FilterOp::NotEquals => format!("{}!={}", f.path, f.value),
        FilterOp::StartsWith => format!("{}^={}", f.path, f.value),
        FilterOp::In => format!("{}~{}", f.path, f.value),
        FilterOp::Exists => format!("{}?", f.path),
    };
    filters.iter().map(one).collect::<Vec<_>>().join("; ")
}

/// Checks a trigger before it is saved.
pub fn validate(trigger: &WebhookTrigger) -> Result<(), String> {
    for filter in &trigger.filters {
        if filter.path.trim().is_empty() {
            return Err("Each webhook filter needs a field, such as body.action.".into());
        }
        if !is_expression(&filter.path) {
            return Err(format!(
                "“{}” isn't a request field: start it with body., headers. or query.",
                filter.path.trim()
            ));
        }
    }
    if !trigger.secret.is_empty() && trigger.signature_header.contains(char::is_whitespace) {
        return Err("The signature header's name can't contain spaces.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(body: &str) -> WebhookRequest {
        WebhookRequest {
            method: "POST".into(),
            path: "/hooks/abc".into(),
            query: "ref=main&who=a%20b".into(),
            headers: vec![("x-github-event".into(), "issues".into()), ("x-github-delivery".into(), "d-1".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    const BODY: &str = r#"{"action":"opened","issue":{"number":7,"title":"Crash {x}","draft":false},"labels":[{"name":"bug"},{"name":"p1"}]}"#;

    #[test]
    fn expressions_resolve_paths_headers_query_and_lists() {
        let r = request(BODY);
        let v = View::new(&r);
        assert_eq!(v.resolve("body.action"), Found::One("opened".into()));
        assert_eq!(v.resolve("body.issue.number"), Found::One("7".into()));
        assert_eq!(v.resolve("body.issue.draft"), Found::One("false".into()));
        assert_eq!(v.resolve("body.labels[].name"), Found::Many(vec!["bug".into(), "p1".into()]));
        assert_eq!(v.resolve("body.labels.1.name"), Found::One("p1".into()));
        assert_eq!(v.resolve("headers.X-GitHub-Event"), Found::One("issues".into()));
        assert_eq!(v.resolve("query.who"), Found::One("a b".into()));
        assert_eq!(v.resolve("body.nope"), Found::Missing);
        assert_eq!(v.resolve("method"), Found::One("POST".into()));
        let plain = request("hello");
        assert_eq!(View::new(&plain).resolve("body"), Found::One("hello".into()));
    }

    #[test]
    fn templates_fill_request_values_and_leave_other_braces() {
        let r = request(BODY);
        let v = View::new(&r);
        let (text, missing) = render("Fix #{{body.issue.number}}: {{ body.issue.title }} {{nope}} {date} {{body.gone}}", &v, true);
        assert_eq!(text, "Fix #7: Crash {{x}} {{nope}} {date} ");
        assert_eq!(missing, vec!["body.gone"]);
        // Through the general template the escaped braces come back.
        let general = crate::automations::template::render(&text, |n| (n == "date").then(|| "today".to_owned()));
        assert_eq!(general, "Fix #7: Crash {x} {nope} today ");
        assert!(uses_request("a {{ headers.x }}"));
        assert!(!uses_request("a {{x}} {date}"));
    }

    #[test]
    fn filters_match_scalars_and_lists() {
        let r = request(BODY);
        let v = View::new(&r);
        let f = |path: &str, op, value: &str| WebhookFilter { path: path.into(), op, value: value.into() };
        assert_eq!(failed_filter(&[f("body.action", FilterOp::Equals, "opened")], &v), None);
        assert_eq!(failed_filter(&[f("body.labels[].name", FilterOp::Equals, "p1")], &v), None);
        assert_eq!(failed_filter(&[f("headers.x-github-event", FilterOp::In, "push, issues")], &v), None);
        assert_eq!(failed_filter(&[f("body.issue.title", FilterOp::StartsWith, "Crash")], &v), None);
        assert_eq!(failed_filter(&[f("body.issue", FilterOp::Exists, "")], &v), None);
        let failed = failed_filter(
            &[f("body.action", FilterOp::Exists, ""), f("body.labels[].name", FilterOp::NotEquals, "bug")],
            &v,
        );
        assert_eq!(failed.as_deref(), Some("Filter 2 (body.labels[].name) didn't match."));
        assert!(failed_filter(&[f("body.missing", FilterOp::NotEquals, "x")], &v).is_some());
    }

    #[test]
    fn filters_read_and_write_as_text() {
        let text = "body.action=opened; body.draft!=true; headers.x-github-event^=pull; body.ref~main,dev; body.issue?";
        let filters = parse_filters(text).unwrap();
        assert_eq!(filters.len(), 5);
        assert_eq!(filters[3].op, FilterOp::In);
        assert_eq!(filters_text(&filters), text);
        assert!(parse_filters("nonsense").is_err());
        assert_eq!(parse_filters("  ").unwrap(), Vec::new());
    }

    #[test]
    fn signatures_are_checked_in_hex_and_base64() {
        let mut r = request(BODY);
        let mut trigger = WebhookTrigger { secret: "s3cret".into(), signature_prefix: "sha256=".into(), ..Default::default() };
        assert!(!signature_ok(&trigger, &r), "no header");
        r.headers.push(("x-hub-signature-256".into(), format!("sha256={}", sign("s3cret", BODY.as_bytes()))));
        assert!(signature_ok(&trigger, &r));
        r.body.push(b' ');
        assert!(!signature_ok(&trigger, &r), "a changed body fails");
        r.body.pop();
        trigger.secret = "other".into();
        assert!(!signature_ok(&trigger, &r));
        // Base64 in a custom header.
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, b"k");
        let tag = ring::hmac::sign(&key, BODY.as_bytes());
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(tag.as_ref());
        let trigger = WebhookTrigger {
            secret: "k".into(),
            signature_header: "X-Signature".into(),
            signature_base64: true,
            ..Default::default()
        };
        let mut r = request(BODY);
        r.headers.push(("x-signature".into(), b64));
        assert!(signature_ok(&trigger, &r));
        assert!(signature_ok(&WebhookTrigger::default(), &request("x")), "no secret, no check");
    }

    #[test]
    fn keys_hash_rendered_templates_and_requests_round_trip() {
        let r = request(BODY);
        let v = View::new(&r);
        let a = key("{{headers.x-github-delivery}}", &v);
        assert_eq!(a.len(), 32);
        assert_eq!(a, key("{{headers.x-github-delivery}}", &v));
        assert_ne!(a, key("{{body.action}}", &v));
        assert_eq!(key("{{body.gone}}", &v), "");
        assert_eq!(key("", &v), "");
        assert_eq!(decode(&encode(&r)).unwrap(), r);
        assert_eq!(new_token().len(), 32);
        assert!(summary(&r).starts_with("POST /hooks/… · "), "{}", summary(&r));
    }
}
