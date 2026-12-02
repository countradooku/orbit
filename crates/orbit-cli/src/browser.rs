//! `orbit browser …`: an agent drives its thread's preview in the Orbit
//! window (open a page, look at it, click, type, press keys, run script),
//! in a tab of its own that the preview marks as the agent's, with a pointer
//! drawn where it clicks.
//!
//! The desktop app listens on loopback with a fresh token and writes where
//! to `<data>/preview-automation.json` (owner-only); each command is one
//! JSON line there and back. The thread is `--thread`, else the one this
//! process runs in (`ORBIT_THREAD`), else the one on screen.

use std::path::Path;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

use crate::error::CliError;
use crate::exec::{Ctx, Outcome};

fn s<'a>(args: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Value::as_str)
}

/// The file the desktop app writes: `{ "port": …, "token": "…", "pid": … }`.
pub const FILE: &str = "preview-automation.json";

/// The request a command sends: the tool, its arguments and the thread.
pub fn request(tool: &str, args: &Map<String, Value>, thread: Option<&str>, token: &str) -> Value {
    let mut args = args.clone();
    args.remove("thread");
    json!({ "token": token, "tool": tool, "thread": thread, "args": args })
}

/// Reads where the app listens.
fn endpoint(data_dir: &Path) -> Result<(u16, String), CliError> {
    let text = std::fs::read_to_string(data_dir.join(FILE)).map_err(|_| {
        CliError::engine("The Orbit window isn’t open: the preview is in the desktop app.".to_owned())
    })?;
    let info: Value = serde_json::from_str(&text).map_err(|e| CliError::engine(e.to_string()))?;
    let port = info["port"].as_u64().and_then(|p| u16::try_from(p).ok()).ok_or_else(|| CliError::engine("Unreadable automation file."))?;
    Ok((port, info["token"].as_str().unwrap_or_default().to_owned()))
}

pub async fn run(ctx: &Ctx, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    let tool = path.get(1).copied().unwrap_or("tabs");
    let data_dir = crate::conn::data_dir(&ctx.global, &ctx.env);
    let (port, token) = endpoint(&data_dir)?;
    let thread = s(args, "thread").map(str::to_owned).or_else(|| ctx.env.thread.clone());
    let line = request(tool, args, thread.as_deref(), &token).to_string();
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|_| CliError::engine("The Orbit window isn’t answering. Is the desktop app open?".to_owned()))?;
    let (read, mut write) = stream.into_split();
    write.write_all(format!("{line}\n").as_bytes()).await.map_err(|e| CliError::engine(e.to_string()))?;
    let mut reply = String::new();
    BufReader::new(read).read_line(&mut reply).await.map_err(|e| CliError::engine(e.to_string()))?;
    let reply: Value = serde_json::from_str(reply.trim()).map_err(|_| CliError::engine("The Orbit window gave no answer."))?;
    if reply["ok"] != true {
        return Err(CliError::engine(reply["error"].as_str().unwrap_or("The preview couldn’t do that.").to_owned()));
    }
    let value = reply["result"].clone();
    let human = human(&value);
    Ok(Outcome::ok(value, human))
}

/// What a person reads: the page and the result, without the image.
fn human(value: &Value) -> String {
    let mut out = String::new();
    if let Some(title) = value["title"].as_str() {
        out.push_str(&format!("{title}\n"));
    }
    if let Some(url) = value["url"].as_str() {
        out.push_str(&format!("{url}\n"));
    }
    if let Some(text) = value["text"].as_str() {
        out.push_str(&format!("\n{text}\n"));
    }
    if let Some(tabs) = value["tabs"].as_array() {
        for tab in tabs {
            let mark = if tab["agent"] == true { "agent" } else { "user" };
            out.push_str(&format!("{} [{mark}] {}\n", tab["url"].as_str().unwrap_or("(blank)"), tab["title"].as_str().unwrap_or("")));
        }
    }
    if !value["value"].is_null() {
        out.push_str(&format!("{}\n", value["value"]));
    }
    if out.is_empty() { "Done.".into() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_carry_the_tool_the_thread_and_the_token() {
        let mut args = Map::new();
        args.insert("url".into(), json!("localhost:3000"));
        args.insert("thread".into(), json!("thr_1"));
        let request = request("open", &args, Some("thr_1"), "secret");
        assert_eq!(request, json!({ "token": "secret", "tool": "open", "thread": "thr_1", "args": { "url": "localhost:3000" } }));
        assert_eq!(human(&json!({ "title": "Home", "url": "http://localhost:3000/" })), "Home\nhttp://localhost:3000/\n");
        assert_eq!(human(&json!({})), "Done.");
    }

    #[test]
    fn a_missing_window_is_explained() {
        let dir = tempfile::tempdir().unwrap();
        let err = endpoint(dir.path()).unwrap_err();
        assert!(err.message.contains("desktop app"));
    }
}
