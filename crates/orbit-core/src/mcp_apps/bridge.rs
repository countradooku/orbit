//! The host side of the MCP Apps bridge: what Orbit answers when an app
//! posts a JSON-RPC message, independent of the web view that carries it.
//!
//! * `ui/initialize` is answered with Orbit's host info and context (theme,
//!   inline display); once the app says `ui/notifications/initialized`, it
//!   is sent the tool call's input and result.
//! * `tools/call` and `resources/read` go to the app's own server through
//!   the engine ([`Action::Forward`]); the engine enforces which tools.
//! * `ui/open-link` opens http(s) links in the system browser.
//! * `ui/notifications/size-changed` resizes the app (within bounds).
//! * `ui/message` and `ui/update-model-context` are refused: an app may not
//!   speak to the agent for the user.

use orbit_proto::McpAppView;
use sonic_rs::{JsonValueTrait, Value, json};

use super::app;

/// What the host does with one message from the app.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Post this JSON to the app.
    Post(String),
    /// Relay `method` with `params` (JSON) to the app's server; answer the
    /// app's request `id` (raw JSON) with [`Bridge::answer`].
    Forward { id: String, method: String, params: String },
    /// Open this link in the system browser.
    OpenLink(String),
    /// The app's content is this tall.
    Resize(f32),
}

/// One app's bridge.
pub struct Bridge {
    view: McpAppView,
    dark: bool,
}

impl Bridge {
    pub fn new(view: McpAppView, dark: bool) -> Self {
        Self { view, dark }
    }

    pub fn view(&self) -> &McpAppView {
        &self.view
    }

    /// What to do about one message the app posted. Anything that isn't
    /// JSON-RPC 2.0 is ignored.
    pub fn on_message(&mut self, text: &str) -> Vec<Action> {
        let Ok(message) = sonic_rs::from_str::<Value>(text) else { return Vec::new() };
        if message.get("jsonrpc").and_then(|v| v.as_str()) != Some("2.0") {
            return Vec::new();
        }
        let Some(method) = message.get("method").and_then(|m| m.as_str()) else { return Vec::new() };
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        let Some(id) = message.get("id").filter(|id| id.is_str() || id.is_number()) else {
            return self.on_notification(method, &params);
        };
        let id = sonic_rs::to_string(id).unwrap_or_else(|_| "null".into());
        match method {
            "ui/initialize" => vec![Action::Post(result(&id, &self.host_info()))],
            "ping" => vec![Action::Post(result(&id, &json!({})))],
            "tools/call" | "resources/read" => vec![Action::Forward {
                id,
                method: method.to_owned(),
                params: sonic_rs::to_string(&params).unwrap_or_else(|_| "{}".into()),
            }],
            "ui/open-link" => {
                let url = params.get("url").and_then(|u| u.as_str()).unwrap_or_default();
                if url.starts_with("https://") || url.starts_with("http://") {
                    vec![Action::OpenLink(url.to_owned()), Action::Post(result(&id, &json!({})))]
                } else {
                    vec![Action::Post(error(&id, -32602, "Only http and https links open."))]
                }
            }
            "ui/request-display-mode" => vec![Action::Post(result(&id, &json!({"mode": "inline"})))],
            "ui/message" | "ui/update-model-context" => {
                vec![Action::Post(error(&id, -32601, "Orbit doesn't let apps write to the agent."))]
            }
            other => vec![Action::Post(error(&id, -32601, &format!("Orbit doesn't offer {other}.")))],
        }
    }

    fn on_notification(&mut self, method: &str, params: &Value) -> Vec<Action> {
        match method {
            "ui/notifications/initialized" => {
                let input = sonic_rs::from_str::<Value>(&self.view.input).unwrap_or_else(|_| json!({}));
                let result = sonic_rs::from_str::<Value>(&self.view.result).unwrap_or_else(|_| json!({"content": []}));
                vec![
                    Action::Post(notification("ui/notifications/tool-input", &json!({"arguments": input}))),
                    Action::Post(notification("ui/notifications/tool-result", &result)),
                ]
            }
            "ui/notifications/size-changed" => match params.get("height").and_then(|h| h.as_f64()) {
                Some(height) => vec![Action::Resize(app::clamp_height(height))],
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn host_info(&self) -> Value {
        json!({
            "protocolVersion": app::APP_PROTOCOL,
            "hostInfo": {"name": "Orbit", "version": env!("CARGO_PKG_VERSION")},
            "hostCapabilities": {"openLinks": {}, "serverTools": {}, "serverResources": {}},
            "hostContext": {
                "theme": if self.dark { "dark" } else { "light" },
                "displayMode": "inline",
                "availableDisplayModes": ["inline"],
                "platform": "desktop",
                "toolInfo": {"tool": {"name": self.view.tool}}
            }
        })
    }

    /// The answer to a forwarded request: the server's result (JSON) or
    /// why it failed.
    pub fn answer(&self, id: &str, outcome: Result<String, String>) -> String {
        match outcome {
            Ok(result) => format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#),
            Err(message) => error(id, -32603, &message),
        }
    }

    /// The host's theme changed.
    pub fn set_dark(&mut self, dark: bool) -> Option<String> {
        if self.dark == dark {
            return None;
        }
        self.dark = dark;
        Some(notification("ui/notifications/host-context-changed", &json!({"theme": if dark { "dark" } else { "light" }})))
    }
}

fn result(id: &str, result: &Value) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{}}}"#, sonic_rs::to_string(result).unwrap_or_else(|_| "{}".into()))
}

fn error(id: &str, code: i64, message: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{code},"message":{}}}}}"#,
        sonic_rs::to_string(message).unwrap_or_else(|_| "\"\"".into())
    )
}

fn notification(method: &str, params: &Value) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":{},"params":{}}}"#,
        sonic_rs::to_string(method).unwrap_or_default(),
        sonic_rs::to_string(params).unwrap_or_else(|_| "{}".into())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge() -> Bridge {
        Bridge::new(
            McpAppView {
                server: "charts".into(),
                tool: "plot".into(),
                input: r#"{"series":"cpu"}"#.into(),
                result: r#"{"content":[{"type":"text","text":"ok"}]}"#.into(),
                ..Default::default()
            },
            true,
        )
    }

    fn parse(action: &Action) -> Value {
        let Action::Post(text) = action else { panic!("{action:?}") };
        sonic_rs::from_str(text).unwrap()
    }

    #[test]
    fn initialize_answers_with_the_host_and_then_sends_the_call() {
        let mut b = bridge();
        let init = b.on_message(r#"{"jsonrpc":"2.0","id":1,"method":"ui/initialize","params":{}}"#);
        let answer = parse(&init[0]);
        assert_eq!(answer["id"].as_u64(), Some(1));
        assert_eq!(answer["result"]["hostContext"]["theme"].as_str(), Some("dark"));
        assert_eq!(answer["result"]["protocolVersion"].as_str(), Some(app::APP_PROTOCOL));
        let after = b.on_message(r#"{"jsonrpc":"2.0","method":"ui/notifications/initialized"}"#);
        assert_eq!(parse(&after[0])["params"]["arguments"]["series"].as_str(), Some("cpu"));
        assert_eq!(parse(&after[1])["params"]["content"][0]["text"].as_str(), Some("ok"));
    }

    #[test]
    fn server_requests_are_forwarded_and_answered_under_the_apps_id() {
        let mut b = bridge();
        let actions = b.on_message(r#"{"jsonrpc":"2.0","id":"r-9","method":"tools/call","params":{"name":"refresh","arguments":{}}}"#);
        let Action::Forward { id, method, params } = &actions[0] else { panic!() };
        assert_eq!((id.as_str(), method.as_str()), ("\"r-9\"", "tools/call"));
        assert!(params.contains("refresh"));
        let answer: Value = sonic_rs::from_str(&b.answer(id, Ok(r#"{"content":[]}"#.into()))).unwrap();
        assert_eq!(answer["id"].as_str(), Some("r-9"));
        let failed: Value = sonic_rs::from_str(&b.answer(id, Err("no".into()))).unwrap();
        assert_eq!(failed["error"]["message"].as_str(), Some("no"));
    }

    #[test]
    fn apps_may_not_write_to_the_agent_or_open_other_schemes() {
        let mut b = bridge();
        let refused = b.on_message(r#"{"jsonrpc":"2.0","id":2,"method":"ui/message","params":{"role":"user"}}"#);
        assert_eq!(parse(&refused[0])["error"]["code"].as_i64(), Some(-32601));
        let link = b.on_message(r#"{"jsonrpc":"2.0","id":3,"method":"ui/open-link","params":{"url":"file:///etc/passwd"}}"#);
        assert!(parse(&link[0])["error"].is_object());
        let ok = b.on_message(r#"{"jsonrpc":"2.0","id":4,"method":"ui/open-link","params":{"url":"https://example.com"}}"#);
        assert_eq!(ok[0], Action::OpenLink("https://example.com".into()));
    }

    #[test]
    fn sizes_are_clamped_and_junk_is_ignored() {
        let mut b = bridge();
        assert_eq!(b.on_message(r#"{"jsonrpc":"2.0","method":"ui/notifications/size-changed","params":{"height":5}}"#), [Action::Resize(app::MIN_HEIGHT)]);
        assert!(b.on_message("not json").is_empty());
        assert!(b.on_message(r#"{"method":"ui/initialize","id":1}"#).is_empty(), "JSON-RPC 2.0 only");
        assert!(b.set_dark(true).is_none());
        assert!(b.set_dark(false).unwrap().contains("\"light\""));
    }
}
