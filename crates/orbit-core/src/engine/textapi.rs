//! Text generation over a model API instead of a coding agent: OpenAI,
//! Anthropic, OpenRouter, or any OpenAI-compatible server (Ollama, LM
//! Studio, vLLM), picked in Settings › Source control.
//!
//! One request per text, no streaming, no tools. The key is sent only in
//! its header and never logged; plain `http://` is accepted only for
//! loopback addresses (`forge::http`), so a key never crosses the network
//! unencrypted.

use std::time::Duration;

use orbit_proto::*;
use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _, Value};

use crate::forge::http;

/// A generation may take this long (local models on a laptop are slow).
const TIMEOUT: Duration = Duration::from_secs(120);
/// Room for the longest task (a pull request body).
const MAX_TOKENS: u32 = 1_500;

/// Writes the answer to `prompt` with `model` on the backend `settings`
/// names. The agent backend is not handled here.
pub(crate) async fn generate(settings: &TextGenSettings, model: &str, prompt: &str) -> Result<String, String> {
    let backend = settings.backend;
    if backend.needs_key() && settings.api_key.is_empty() {
        return Err(format!("Add your {} API key in Settings › Source control.", backend.label()));
    }
    if model.is_empty() {
        return Err("Pick a model in Settings › Source control.".into());
    }
    let base = settings.endpoint();
    let (url, headers, body) = match backend {
        TextBackend::Anthropic => {
            let headers = vec![
                ("x-api-key", settings.api_key.clone()),
                ("anthropic-version", "2023-06-01".to_owned()),
                ("content-type", "application/json".to_owned()),
            ];
            let body = format!(
                r#"{{"model":{},"max_tokens":{MAX_TOKENS},"messages":[{{"role":"user","content":{}}}]}}"#,
                quote(model),
                quote(prompt)
            );
            (format!("{base}/messages"), headers, body)
        }
        _ => {
            let mut headers = vec![("content-type", "application/json".to_owned())];
            if !settings.api_key.is_empty() {
                headers.push(("authorization", format!("Bearer {}", settings.api_key)));
            }
            if backend == TextBackend::OpenRouter {
                headers.push(("x-title", "Orbit".to_owned()));
            }
            let body = format!(
                r#"{{"model":{},"max_tokens":{MAX_TOKENS},"temperature":0.2,"messages":[{{"role":"user","content":{}}}]}}"#,
                quote(model),
                quote(prompt)
            );
            (format!("{base}/chat/completions"), headers, body)
        }
    };
    let response = http::send_with("POST", &url, &headers, Some(body.into_bytes()), TIMEOUT).await.map_err(|e| e.to_string())?;
    let name = if backend == TextBackend::Compatible { "The server".to_owned() } else { backend.label().to_owned() };
    let value: Option<Value> = sonic_rs::from_slice(&response.body).ok();
    if response.status != 200 {
        let why = value.as_ref().map(error_message).filter(|m| !m.is_empty());
        return Err(match (response.status, why) {
            (401 | 403, _) => format!("{name} refused the API key (HTTP {}). Check it in Settings › Source control.", response.status),
            (404, Some(why)) => format!("{name} doesn’t know that model or address: {why}"),
            (status, Some(why)) => format!("{name} answered HTTP {status}: {why}"),
            (status, None) => format!("{name} answered HTTP {status}."),
        });
    }
    let value = value.ok_or_else(|| format!("{name} sent an answer Orbit can’t read."))?;
    let text = match backend {
        TextBackend::Anthropic => anthropic_text(&value),
        _ => openai_text(&value),
    };
    let text = strip_thinking(&text).trim().to_owned();
    if text.is_empty() { Err(format!("{name} answered with nothing.")) } else { Ok(text) }
}

fn quote(text: &str) -> String {
    sonic_rs::to_string(text).unwrap_or_else(|_| "\"\"".into())
}

/// `choices[0].message.content` of a chat completion.
pub(crate) fn openai_text(v: &Value) -> String {
    v.get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .to_owned()
}

/// The text blocks of an Anthropic message, joined.
pub(crate) fn anthropic_text(v: &Value) -> String {
    let Some(blocks) = v.get("content").and_then(|c| c.as_array()) else { return String::new() };
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
        .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join("")
}

/// `error.message` (OpenAI, Anthropic, OpenRouter) or a bare `error`
/// string (Ollama).
fn error_message(v: &Value) -> String {
    let error = v.get("error");
    error
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
        .or_else(|| error.and_then(|e| e.as_str()))
        .unwrap_or_default()
        .to_owned()
}

/// Reasoning models served locally often print `<think>…</think>` first.
fn strip_thinking(text: &str) -> &str {
    match (text.find("<think>"), text.find("</think>")) {
        (Some(open), Some(close)) if open < close && text[..open].trim().is_empty() => &text[close + "</think>".len()..],
        _ => text,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    /// A one-request HTTP server on loopback that answers `status` and
    /// `body`, and hands back the request it got.
    pub(crate) async fn serve_once(status: u16, body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request);
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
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
        (address, task)
    }

    #[tokio::test]
    async fn an_openai_compatible_server_writes_the_text() {
        let (endpoint, request) = serve_once(200, r#"{"choices":[{"message":{"role":"assistant","content":"<think>hmm</think>\nfix-login-redirect"}}]}"#).await;
        let settings = TextGenSettings { backend: TextBackend::Compatible, endpoint, ..Default::default() };
        let text = generate(&settings, "qwen2.5", "Name the branch").await.unwrap();
        assert_eq!(text, "fix-login-redirect");
        let request = request.await.unwrap();
        assert!(request.starts_with("POST /v1/chat/completions"), "{request}");
        assert!(request.contains(r#""model":"qwen2.5""#) && request.contains("Name the branch"), "{request}");
        assert!(!request.to_ascii_lowercase().contains("authorization"), "no key, no header");
    }

    #[tokio::test]
    async fn anthropic_gets_its_own_headers_and_shape() {
        let (endpoint, request) = serve_once(200, r#"{"content":[{"type":"text","text":"Add dark mode"}]}"#).await;
        let settings = TextGenSettings { backend: TextBackend::Anthropic, endpoint, api_key: "sk-ant-test".into(), ..Default::default() };
        assert_eq!(generate(&settings, "claude-haiku-4-5", "Title").await.unwrap(), "Add dark mode");
        let request = request.await.unwrap().to_ascii_lowercase();
        assert!(request.starts_with("post /v1/messages"), "{request}");
        assert!(request.contains("x-api-key: sk-ant-test") && request.contains("anthropic-version: 2023-06-01"));
    }

    #[tokio::test]
    async fn failures_say_what_to_fix() {
        let settings = TextGenSettings { backend: TextBackend::OpenAi, ..Default::default() };
        assert!(generate(&settings, "gpt-4o-mini", "x").await.unwrap_err().contains("API key"));
        let (endpoint, _) = serve_once(401, r#"{"error":{"message":"Incorrect API key provided"}}"#).await;
        let settings = TextGenSettings { backend: TextBackend::OpenAi, endpoint, api_key: "sk-bad".into(), ..Default::default() };
        let err = generate(&settings, "gpt-4o-mini", "x").await.unwrap_err();
        assert!(err.contains("refused the API key"), "{err}");
        let (endpoint, _) = serve_once(404, r#"{"error":"model 'nope' not found"}"#).await;
        let settings = TextGenSettings { backend: TextBackend::Compatible, endpoint, ..Default::default() };
        let err = generate(&settings, "nope", "x").await.unwrap_err();
        assert!(err.contains("model 'nope' not found"), "{err}");
    }
}
