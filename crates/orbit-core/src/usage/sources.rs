//! External limit sources: hubs that report the limits of accounts this
//! computer's agents don't sign in to.
//!
//! * **HTTP**: `GET <url>` (with `Authorization: Bearer <key>` when a key is
//!   set) answers `{"version": 1, "accounts": [{"id", "label",
//!   "providerInstanceId"?, "windows": [{"id", "kind", "label",
//!   "usedPercent", "resetsAt"?}]}]}`, the format T3 Code's HTTP sources
//!   use.
//! * **CLIProxyAPI**: the hub's management API (`/v0/management/…`, with the
//!   management key) lists its sign-ins (`auth-files`); each Claude and
//!   Codex one is asked for its usage through the hub (`api-call`), which
//!   answers with the provider's own usage response.
//!
//! Each account becomes a board account with `external` set to the
//! source's name. Plain `http://` only reaches this computer.

use orbit_proto::*;
use sonic_rs::{JsonContainerTrait as _, JsonValueMutTrait as _, JsonValueTrait as _, Value, json};

/// Answers larger than this are refused.
const MAX_ANSWER: usize = 1024 * 1024;
const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

fn window_state(id: &str, label: &str, used_percent: f64, resets_ms: u64) -> QuotaWindowState {
    let used = (used_percent / 100.0).clamp(0.0, 1.0) as f32;
    let (described, span_ms) = describe_window(id);
    QuotaWindowState {
        window: QuotaWindow { window: id.to_owned(), utilization: Some(used), resets_ms, rejected: used >= 1.0 },
        label: if label.trim().is_empty() { described } else { label.trim().to_owned() },
        span_ms,
        burn_per_hour: None,
        runs_out_ms: None,
    }
}

fn timestamp_ms(text: &str) -> u64 {
    text.parse::<jiff::Timestamp>().map(|t| t.as_millisecond().max(0) as u64).unwrap_or(0)
}

fn kind_of(hint: &str) -> ProviderKind {
    let hint = hint.to_ascii_lowercase();
    if hint.contains("codex") || hint.contains("openai") || hint.contains("chatgpt") {
        ProviderKind::Codex
    } else {
        ProviderKind::Claude
    }
}

/// An HTTP source's answer, as board accounts.
pub fn parse_http(source: &LimitSource, json: &str, now_ms: u64) -> Result<Vec<AccountQuota>, String> {
    if json.len() > MAX_ANSWER {
        return Err("The source’s answer is larger than 1 MB.".into());
    }
    let value: Value = sonic_rs::from_str(json).map_err(|_| "The source didn’t answer with JSON.".to_owned())?;
    if value.get("version").and_then(|v| v.as_u64()) != Some(1) {
        return Err("The source answered an unknown format (expected version 1).".into());
    }
    let accounts = value.get("accounts").and_then(|a| a.as_array()).ok_or("The source’s answer has no accounts list.")?;
    let name = source.display_name();
    let mut out = Vec::new();
    for account in accounts.iter() {
        let Some(id) = account.get("id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else { continue };
        let label = account.get("label").and_then(|v| v.as_str()).unwrap_or(id);
        let hint = account.get("providerInstanceId").and_then(|v| v.as_str()).unwrap_or(label);
        let windows = account
            .get("windows")
            .and_then(|w| w.as_array())
            .map(|ws| {
                ws.iter()
                    .filter_map(|w| {
                        let wid = w.get("id").and_then(|v| v.as_str())?;
                        let used = w.get("usedPercent").and_then(|v| v.as_f64())?;
                        let label = w.get("label").and_then(|v| v.as_str()).unwrap_or_default();
                        let resets = w.get("resetsAt").and_then(|v| v.as_str()).map(timestamp_ms).unwrap_or(0);
                        Some(window_state(wid, label, used, resets))
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push(AccountQuota {
            instance: format!("{}:{id}", source.id),
            kind: kind_of(hint),
            name: label.to_owned(),
            windows,
            status: QuotaStatus::Ok,
            updated_ms: now_ms,
            source: QuotaSource::Provider,
            external: Some(name.clone()),
            ..Default::default()
        });
    }
    Ok(out)
}

/// One sign-in a CLIProxyAPI hub lists.
#[derive(Clone, Debug, PartialEq)]
pub struct HubAccount {
    pub id: String,
    pub auth_index: String,
    /// `claude`, `codex`, …
    pub provider: String,
    pub email: Option<String>,
    pub chatgpt_account: Option<String>,
}

/// The hub's `auth-files` answer: enabled Claude and Codex sign-ins, and
/// the providers it has that Orbit can't read.
pub fn parse_auth_files(json: &str) -> Result<(Vec<HubAccount>, Vec<String>), String> {
    let value: Value = sonic_rs::from_str(json).map_err(|_| "The hub didn’t answer with JSON.".to_owned())?;
    let files = value.get("files").and_then(|f| f.as_array()).ok_or("The hub’s answer has no files list.")?;
    let (mut readable, mut unread) = (Vec::new(), Vec::new());
    for file in files.iter() {
        if file.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let text = |key: &str| file.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        let (Some(id), Some(auth_index), Some(provider)) = (text("id"), text("auth_index"), text("provider")) else { continue };
        if provider != "claude" && provider != "codex" {
            if !provider.trim().is_empty() && !unread.contains(&provider) {
                unread.push(provider);
            }
            continue;
        }
        let chatgpt_account = file.get("id_token").and_then(|t| t.get("chatgpt_account_id")).and_then(|v| v.as_str()).map(str::to_owned);
        readable.push(HubAccount { id, auth_index, provider, email: text("email"), chatgpt_account });
    }
    unread.sort();
    Ok((readable, unread))
}

/// The `api-call` body that asks the hub to read `account`'s usage.
pub fn usage_call(account: &HubAccount) -> String {
    let (url, header) = if account.provider == "codex" {
        let mut header = json!({
            "Authorization": "Bearer $TOKEN$",
            "Content-Type": "application/json",
            "OpenAI-Beta": "codex-1",
            "Originator": "Codex Desktop",
        });
        if let (Some(id), Some(object)) = (&account.chatgpt_account, header.as_object_mut()) {
            object.insert("Chatgpt-Account-Id", id.as_str());
        }
        (CODEX_USAGE_URL, header)
    } else {
        (
            super::claude::USAGE_URL,
            json!({ "Authorization": "Bearer $TOKEN$", "anthropic-beta": "oauth-2025-04-20", "User-Agent": "claude-code/2.1.0" }),
        )
    };
    json!({ "auth_index": account.auth_index.clone(), "method": "GET", "url": url, "header": header }).to_string()
}

/// Codex's `wham/usage` answer as windows (`primary_window`,
/// `secondary_window`: `used_percent`, `reset_at` in seconds,
/// `limit_window_seconds`).
pub fn parse_codex_usage(json: &str) -> Result<(Vec<QuotaWindowState>, Option<String>), String> {
    let value: Value = sonic_rs::from_str(json).map_err(|_| "Codex’s usage answer was unreadable.".to_owned())?;
    let plan = value.get("plan_type").and_then(|v| v.as_str()).map(humanize_id);
    let mut windows = Vec::new();
    if let Some(limits) = value.get("rate_limit") {
        for key in ["primary_window", "secondary_window"] {
            let Some(w) = limits.get(key).filter(|w| !w.is_null()) else { continue };
            let Some(used) = w.get("used_percent").and_then(|v| v.as_f64()) else { continue };
            let seconds = w.get("limit_window_seconds").and_then(|v| v.as_u64()).unwrap_or(0);
            let id = match seconds {
                0 => key.trim_end_matches("_window").to_owned(),
                s if s % 86_400 == 0 => format!("{}d", s / 86_400),
                s if s % 3_600 == 0 => format!("{}h", s / 3_600),
                s => format!("{}m", (s / 60).max(1)),
            };
            let resets = w.get("reset_at").and_then(|v| v.as_u64()).map(|s| s * 1000).unwrap_or(0);
            windows.push(window_state(&id, "", used, resets));
        }
    }
    Ok((windows, plan))
}

/// The hub's `api-call` answer: the provider's status and body.
pub fn parse_api_call(json: &str) -> Result<String, String> {
    let value: Value = sonic_rs::from_str(json).map_err(|_| "The hub didn’t answer with JSON.".to_owned())?;
    let status = value.get("status_code").and_then(|v| v.as_u64()).unwrap_or(0);
    if !(200..300).contains(&status) {
        return Err(format!("The provider refused the hub’s request (HTTP {status})."));
    }
    Ok(value.get("body").and_then(|v| v.as_str()).unwrap_or_default().to_owned())
}

/// A hub account's reading, as a board account.
pub fn hub_account(source: &LimitSource, account: &HubAccount, body: Result<String, String>, now_ms: u64) -> AccountQuota {
    let kind = kind_of(&account.provider);
    let name = account.email.clone().unwrap_or_else(|| account.id.clone());
    let mut quota = AccountQuota {
        instance: format!("{}:{}", source.id, account.id),
        kind,
        name,
        external: Some(source.display_name()),
        updated_ms: now_ms,
        source: QuotaSource::Provider,
        ..Default::default()
    };
    let read = body.and_then(|body| match kind {
        ProviderKind::Codex => parse_codex_usage(&body),
        _ => super::claude::parse_usage(&body).map(|ws| {
            let states = ws
                .into_iter()
                .map(|w| {
                    let (label, span_ms) = describe_window(&w.window);
                    QuotaWindowState { window: w, label, span_ms, burn_per_hour: None, runs_out_ms: None }
                })
                .collect();
            (states, None)
        }),
    });
    match read {
        Ok((windows, plan)) => {
            quota.windows = windows;
            quota.plan = plan;
            quota.status = QuotaStatus::Ok;
        }
        Err(message) => quota.status = QuotaStatus::Unavailable(message),
    }
    quota
}

/// The base of a hub's management API: a pasted panel address
/// (`…/management.html`) works too.
pub fn management_url(hub: &str, path: &str) -> String {
    let base = hub.trim().trim_end_matches('/');
    let base = base.strip_suffix("/management.html").unwrap_or(base).trim_end_matches('/');
    format!("{base}/v0/management/{path}")
}

/// Reads one source. `key` is its token or management key.
pub async fn read(source: LimitSource, key: Option<String>) -> Result<Vec<AccountQuota>, String> {
    let auth = |key: &Option<String>| -> Vec<(&'static str, String)> {
        let mut headers = vec![("accept", "application/json".to_owned())];
        if let Some(key) = key.as_ref().filter(|k| !k.is_empty()) {
            headers.push(("authorization", format!("Bearer {key}")));
        }
        headers
    };
    let fetch = |method: &'static str, url: String, body: Option<String>, key: Option<String>| async move {
        let mut headers = auth(&key);
        if body.is_some() {
            headers.push(("content-type", "application/json".to_owned()));
        }
        let response = crate::forge::http::send(method, &url, &headers, body.map(String::into_bytes)).await.map_err(|e| e.to_string())?;
        match response.status {
            200..=299 => Ok(String::from_utf8_lossy(&response.body).into_owned()),
            401 | 403 => Err("The source didn’t accept the key.".to_owned()),
            status => Err(format!("The source answered {status}.")),
        }
    };
    let now = now_ms();
    match source.kind {
        LimitSourceKind::Http => {
            let text = fetch("GET", source.url.clone(), None, key).await?;
            parse_http(&source, &text, now)
        }
        LimitSourceKind::Cliproxy => {
            if key.as_deref().is_none_or(str::is_empty) {
                return Err("Set the hub’s management key.".into());
            }
            let files = fetch("GET", management_url(&source.url, "auth-files"), None, key.clone()).await?;
            let (accounts, _unread) = parse_auth_files(&files)?;
            let mut out = Vec::new();
            for account in &accounts {
                let call = fetch("POST", management_url(&source.url, "api-call"), Some(usage_call(account)), key.clone()).await;
                let body = call.and_then(|answer| parse_api_call(&answer));
                out.push(hub_account(&source, account, body, now));
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(kind: LimitSourceKind) -> LimitSource {
        LimitSource { id: "hub".into(), kind, label: String::new(), url: "https://hub.example.com/quota".into(), enabled: true, has_key: false }
    }

    #[test]
    fn an_http_source_answers_accounts_with_windows() {
        let json = r#"{"version":1,"accounts":[
            {"id":"a1","label":"Team Claude","windows":[
                {"id":"five_hour","kind":"session","label":"5-hour","usedPercent":42,"resetsAt":"2026-12-02T15:00:00Z"},
                {"id":"seven_day","kind":"weekly","label":"","usedPercent":100}]},
            {"id":"a2","label":"Shared","providerInstanceId":"codex-team","windows":[]},
            {"label":"no id"}]}"#;
        let accounts = parse_http(&source(LimitSourceKind::Http), json, 5).unwrap();
        assert_eq!(accounts.len(), 2);
        let a = &accounts[0];
        assert_eq!((a.instance.as_str(), a.name.as_str(), a.kind), ("hub:a1", "Team Claude", ProviderKind::Claude));
        assert_eq!(a.external.as_deref(), Some("hub.example.com"), "named after the host without a label");
        assert_eq!(a.windows[0].window.utilization, Some(0.42));
        assert!(a.windows[0].window.resets_ms > 0);
        assert_eq!(a.windows[1].label, "Weekly");
        assert!(a.windows[1].window.rejected);
        assert_eq!(accounts[1].kind, ProviderKind::Codex);
        assert!(parse_http(&source(LimitSourceKind::Http), r#"{"version":2,"accounts":[]}"#, 0).unwrap_err().contains("version 1"));
        assert!(parse_http(&source(LimitSourceKind::Http), "<html>", 0).is_err());
    }

    #[test]
    fn a_cliproxy_hub_lists_its_sign_ins_and_reads_each() {
        let files = r#"{"files":[
            {"id":"claude-a.json","auth_index":"1","provider":"claude","email":"a@x.dev"},
            {"id":"codex-b.json","auth_index":"2","provider":"codex","id_token":{"chatgpt_account_id":"acct-9"}},
            {"id":"off.json","auth_index":"3","provider":"claude","disabled":true},
            {"id":"g.json","auth_index":"4","provider":"gemini"}]}"#;
        let (accounts, unread) = parse_auth_files(files).unwrap();
        assert_eq!(accounts.len(), 2);
        assert_eq!(unread, ["gemini"]);
        let call: Value = sonic_rs::from_str(&usage_call(&accounts[1])).unwrap();
        assert_eq!(call["auth_index"].as_str(), Some("2"));
        assert_eq!(call["url"].as_str(), Some(CODEX_USAGE_URL));
        assert_eq!(call["header"]["Chatgpt-Account-Id"].as_str(), Some("acct-9"));

        let codex = r#"{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":30,"reset_at":1796000000,"limit_window_seconds":18000},
            "secondary_window":{"used_percent":10,"limit_window_seconds":604800}}}"#;
        let answer = format!(r#"{{"status_code":200,"body":{}}}"#, sonic_rs::to_string(codex).unwrap());
        let quota = hub_account(&source(LimitSourceKind::Cliproxy), &accounts[1], parse_api_call(&answer), 7);
        assert_eq!(quota.status, QuotaStatus::Ok);
        let labels: Vec<&str> = quota.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["5-hour", "Weekly"]);
        assert_eq!(quota.windows[0].window.resets_ms, 1_796_000_000_000);
        assert_eq!(quota.plan.as_deref(), Some("Plus"));

        let refused = hub_account(&source(LimitSourceKind::Cliproxy), &accounts[0], parse_api_call(r#"{"status_code":401,"body":""}"#), 7);
        assert!(matches!(refused.status, QuotaStatus::Unavailable(ref m) if m.contains("401")));
        assert_eq!(refused.name, "a@x.dev");
        assert_eq!(management_url("https://hub.lan/management.html", "auth-files"), "https://hub.lan/v0/management/auth-files");
        assert_eq!(management_url("https://hub.lan/", "api-call"), "https://hub.lan/v0/management/api-call");
    }
}
