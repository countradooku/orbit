//! Reading an app from its server's answers, and the document Orbit draws.
//! Pure functions, unit-tested.

use base64::Engine as _;
use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};

/// The MIME type of an app's HTML resource.
pub const MIME: &str = "text/html;profile=mcp-app";
/// The MCP extension id clients announce to get apps.
pub const EXTENSION: &str = "io.modelcontextprotocol/ui";
/// The MCP Apps protocol version Orbit speaks to apps.
pub const APP_PROTOCOL: &str = "2026-01-26";
/// Apps larger than this are not drawn.
pub const MAX_HTML: usize = 5 * 1024 * 1024;
const MAX_URI: usize = 4096;
const MAX_DOMAINS: usize = 32;
const MAX_DOMAIN: usize = 256;

/// An app's own height, kept within reason.
pub const MIN_HEIGHT: f32 = 80.;
pub const DEFAULT_HEIGHT: f32 = 320.;
pub const MAX_HEIGHT: f32 = 2000.;

/// The `ui://` resource a tool definition names (`_meta.ui.resourceUri`,
/// or the older flat `_meta["ui/resourceUri"]`).
pub fn resource_uri(tool: &Value) -> Option<String> {
    let meta = tool.get("_meta")?;
    let uri = meta.get("ui").and_then(|ui| ui.get("resourceUri")).or_else(|| meta.get("ui/resourceUri"))?.as_str()?;
    (uri.starts_with("ui://") && uri.len() <= MAX_URI).then(|| uri.to_owned())
}

/// Whether an app may call `tool`: its `_meta.ui.visibility`, when it has
/// one, must include `app` (a model-only tool stays out of the app's reach).
pub fn callable_by_app(tool: &Value) -> bool {
    match tool.get("_meta").and_then(|m| m.get("ui")).and_then(|ui| ui.get("visibility")).and_then(|v| v.as_array()) {
        Some(list) => list.iter().any(|v| v.as_str() == Some("app")),
        None => true,
    }
}

/// A tool's title (`title`, or `annotations.title`).
pub fn tool_title(tool: &Value) -> Option<String> {
    tool.get("title")
        .or_else(|| tool.get("annotations").and_then(|a| a.get("title")))
        .and_then(|t| t.as_str())
        .filter(|t| !t.trim().is_empty())
        .map(str::to_owned)
}

/// The origins an app declared it needs. Anything not a plain
/// `scheme://host[:port]` (with an optional `*.` for subdomains) is dropped,
/// so a declaration can't widen the policy with keywords or paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Csp {
    pub connect: Vec<String>,
    pub resource: Vec<String>,
    pub frame: Vec<String>,
    pub base_uri: Vec<String>,
}

impl Csp {
    pub fn read(value: Option<&Value>) -> Self {
        let list = |key: &str| -> Vec<String> {
            value
                .and_then(|v| v.get(key))
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|d| d.as_str())
                        .filter(|d| valid_origin(d))
                        .take(MAX_DOMAINS)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            connect: list("connectDomains"),
            resource: list("resourceDomains"),
            frame: list("frameDomains"),
            base_uri: list("baseUriDomains"),
        }
    }

    /// The policy: nothing but inline code and the declared origins. Not
    /// even the document's own origin, which is nothing of Orbit's anyway.
    pub fn policy(&self) -> String {
        let resources = self.resource.join(" ");
        let with = |base: &str, extra: &str| format!("{base} {extra}").trim().to_owned();
        let or_none = |list: &[String]| if list.is_empty() { "'none'".to_owned() } else { list.join(" ") };
        [
            "default-src 'none'".to_owned(),
            with("script-src 'unsafe-inline'", &resources),
            with("style-src 'unsafe-inline'", &resources),
            with("img-src data: blob:", &resources),
            with("font-src data:", &resources),
            with("media-src data: blob:", &resources),
            format!("connect-src {}", or_none(&self.connect)),
            with("frame-src blob:", &self.frame.join(" ")),
            "object-src 'none'".to_owned(),
            format!("base-uri {}", or_none(&self.base_uri)),
            "form-action 'none'".to_owned(),
        ]
        .join("; ")
    }
}

/// Whether `origin` is `http(s)://` or `ws(s)://` with a host of letters,
/// digits, dashes and dots (optionally starting `*.`) and an optional port.
fn valid_origin(origin: &str) -> bool {
    if origin.len() > MAX_DOMAIN {
        return false;
    }
    let Some((scheme, rest)) = origin.split_once("://") else { return false };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "ws" | "wss") {
        return false;
    }
    let rest = rest.strip_prefix("*.").unwrap_or(rest);
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    let port_ok = port.is_none_or(|p| (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()));
    let host_ok = !host.is_empty()
        && host.split('.').all(|label| !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    port_ok && host_ok
}

/// The app's document with its policy as the first thing in it (after the
/// doctype, which keeps standards mode).
pub fn with_policy(html: &str, csp: &Csp) -> String {
    let meta = format!(
        r#"<meta http-equiv="Content-Security-Policy" content="{}">"#,
        csp.policy().replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
    );
    let body = html.strip_prefix('\u{feff}').unwrap_or(html);
    let trimmed = body.trim_start();
    if trimmed.len() >= 9 && trimmed[..9].eq_ignore_ascii_case("<!doctype") {
        let end = trimmed.find('>').map(|i| i + 1).unwrap_or(trimmed.len());
        format!("{}{meta}{}", &trimmed[..end], &trimmed[end..])
    } else {
        format!("<!doctype html>{meta}{body}")
    }
}

/// What a `resources/read` of an app gives: its HTML, declared origins and
/// whether it wants a border.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resource {
    pub html: String,
    pub csp: Csp,
    pub prefers_border: bool,
}

/// Reads the app's HTML out of a `resources/read` result.
pub fn read_resource(result: &Value, uri: &str) -> Result<Resource, String> {
    let contents = result.get("contents").and_then(|c| c.as_array()).ok_or("The server sent no app.")?;
    let content = contents
        .iter()
        .find(|c| c.get("uri").and_then(|u| u.as_str()) == Some(uri))
        .or_else(|| contents.iter().next())
        .ok_or("The server sent no app.")?;
    let mime = content.get("mimeType").and_then(|m| m.as_str()).unwrap_or(MIME);
    if !mime.to_ascii_lowercase().starts_with("text/html") {
        return Err(format!("The app is {mime}, not HTML."));
    }
    let html = match (content.get("text").and_then(|t| t.as_str()), content.get("blob").and_then(|b| b.as_str())) {
        (Some(text), _) => text.to_owned(),
        (None, Some(blob)) => {
            if blob.len() > MAX_HTML * 4 / 3 + 4 {
                return Err("The app is too large to show.".into());
            }
            let bytes = base64::engine::general_purpose::STANDARD.decode(blob).map_err(|_| "The app's data is damaged.")?;
            String::from_utf8(bytes).map_err(|_| "The app isn't text.")?
        }
        (None, None) => return Err("The server sent no app.".into()),
    };
    if html.len() > MAX_HTML {
        return Err("The app is too large to show.".into());
    }
    let ui = content.get("_meta").and_then(|m| m.get("ui"));
    Ok(Resource {
        html,
        csp: Csp::read(ui.and_then(|u| u.get("csp"))),
        prefers_border: ui.and_then(|u| u.get("prefersBorder")).and_then(|b| b.as_bool()).unwrap_or(false),
    })
}

/// An app's requested height, kept between [`MIN_HEIGHT`] and [`MAX_HEIGHT`].
pub fn clamp_height(height: f64) -> f32 {
    if !height.is_finite() {
        return DEFAULT_HEIGHT;
    }
    (height as f32).clamp(MIN_HEIGHT, MAX_HEIGHT).round()
}

/// The tool result an app is shown: the text Orbit kept of it, as MCP text
/// content (or the result itself, when Orbit kept it as JSON).
pub fn tool_result(output: &str, is_error: bool) -> String {
    if let Ok(value) = sonic_rs::from_str::<Value>(output)
        && value.get("content").and_then(|c| c.as_array()).is_some()
    {
        return output.to_owned();
    }
    sonic_rs::to_string(&sonic_rs::json!({"content": [{"type": "text", "text": output}], "isError": is_error}))
        .unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonic_rs::json;

    #[test]
    fn a_tools_app_is_its_ui_resource() {
        assert_eq!(resource_uri(&json!({"_meta": {"ui": {"resourceUri": "ui://charts/plot"}}})).as_deref(), Some("ui://charts/plot"));
        assert_eq!(resource_uri(&json!({"_meta": {"ui/resourceUri": "ui://old"}})).as_deref(), Some("ui://old"));
        assert_eq!(resource_uri(&json!({"_meta": {"ui": {"resourceUri": "https://x"}}})), None, "only ui://");
        assert_eq!(resource_uri(&json!({"name": "plain"})), None);
    }

    #[test]
    fn model_only_tools_are_out_of_an_apps_reach() {
        assert!(callable_by_app(&json!({"name": "a"})));
        assert!(callable_by_app(&json!({"_meta": {"ui": {"visibility": ["model", "app"]}}})));
        assert!(!callable_by_app(&json!({"_meta": {"ui": {"visibility": ["model"]}}})));
    }

    #[test]
    fn the_policy_allows_only_declared_plain_origins() {
        let csp = Csp::read(Some(&json!({
            "connectDomains": ["https://api.example.com", "https://*.cdn.example.com:8443", "'unsafe-eval'", "https://a.com/path", "*"],
            "resourceDomains": ["https://cdn.example.com"]
        })));
        assert_eq!(csp.connect, ["https://api.example.com", "https://*.cdn.example.com:8443"]);
        let policy = csp.policy();
        assert!(policy.starts_with("default-src 'none'"));
        assert!(policy.contains("connect-src https://api.example.com https://*.cdn.example.com:8443"));
        assert!(policy.contains("script-src 'unsafe-inline' https://cdn.example.com"));
        assert!(policy.contains("base-uri 'none'"));
        assert!(!policy.contains("unsafe-eval"));
        assert!(Csp::default().policy().contains("connect-src 'none'"), "no fetches unless declared");
    }

    #[test]
    fn the_policy_comes_first_in_the_document() {
        let csp = Csp::default();
        let doc = with_policy("<!DOCTYPE html><html><script>x()</script>", &csp);
        assert!(doc.starts_with("<!DOCTYPE html><meta http-equiv=\"Content-Security-Policy\""));
        assert!(doc.ends_with("<html><script>x()</script>"));
        let bare = with_policy("<div>hi</div>", &csp);
        assert!(bare.starts_with("<!doctype html><meta http-equiv="));
        assert!(!with_policy("<p>", &Csp { connect: vec!["https://a.b".into()], ..Csp::default() }).contains("\"https"));
    }

    #[test]
    fn resources_are_read_as_text_or_base64_and_checked() {
        let text = json!({"contents": [{"uri": "ui://a", "mimeType": MIME, "text": "<p>hi</p>",
            "_meta": {"ui": {"prefersBorder": true, "csp": {"connectDomains": ["https://api.a.com"]}}}}]});
        let resource = read_resource(&text, "ui://a").unwrap();
        assert_eq!(resource.html, "<p>hi</p>");
        assert!(resource.prefers_border);
        assert_eq!(resource.csp.connect, ["https://api.a.com"]);
        let blob = json!({"contents": [{"uri": "ui://a", "mimeType": MIME, "blob": base64::engine::general_purpose::STANDARD.encode("<b>x</b>")}]});
        assert_eq!(read_resource(&blob, "ui://a").unwrap().html, "<b>x</b>");
        let png = json!({"contents": [{"uri": "ui://a", "mimeType": "image/png", "blob": "AAAA"}]});
        assert!(read_resource(&png, "ui://a").is_err());
        assert!(read_resource(&json!({}), "ui://a").is_err());
    }

    #[test]
    fn heights_and_results_are_kept_in_shape() {
        assert_eq!(clamp_height(10.), MIN_HEIGHT);
        assert_eq!(clamp_height(99999.), MAX_HEIGHT);
        assert_eq!(clamp_height(f64::NAN), DEFAULT_HEIGHT);
        assert_eq!(clamp_height(400.4), 400.);
        let result: Value = sonic_rs::from_str(&tool_result("42 rows", false)).unwrap();
        assert_eq!(result["content"][0]["text"].as_str(), Some("42 rows"));
        let raw = r#"{"content":[{"type":"text","text":"x"}],"structuredContent":{"n":1}}"#;
        assert_eq!(tool_result(raw, false), raw);
    }
}
