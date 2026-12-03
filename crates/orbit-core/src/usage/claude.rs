//! Claude plan limits from Claude Code's own sign-in.
//!
//! Claude Code keeps its OAuth credentials in `<config dir>/.credentials.json`
//! (`~/.claude` unless `CLAUDE_CONFIG_DIR` points elsewhere; that is how a
//! second account works), or in the macOS keychain. Orbit reads the access
//! token and asks `GET https://api.anthropic.com/api/oauth/usage`, the
//! endpoint behind Claude Code's `/usage`: one small request, no model call,
//! nothing spent. It never refreshes the token (that would rotate the
//! refresh token under the CLI's feet); an expired one waits until Claude
//! Code next runs and renews it.
//!
//! Banked resets ("Use reset") come in the same answer, under
//! `cedar_ember` when asked for with `?cedar_ember=1` ([`parse_resets`]);
//! one is redeemed with a POST to the organization's `reset_rate_limits`
//! ([`use_reset`]), which takes a request id so a retry claims the same
//! reset rather than a second one.
//!
//! The response names each window (`five_hour`, `seven_day`,
//! `seven_day_opus`, …) with `utilization` in percent and an RFC 3339
//! `resets_at`. Inactive windows are `null`. The ids match the ones running
//! sessions report in their `rate_limit_event`s, so both sources update the
//! same windows.

use std::path::{Path, PathBuf};

use orbit_proto::*;
use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _, Value};

use super::{ReadError, Reading};

pub const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// The usage endpoint with banked resets included.
const USAGE_WITH_RESETS_URL: &str = "https://api.anthropic.com/api/oauth/usage?cedar_ember=1";
const API_BASE: &str = "https://api.anthropic.com";
const RESET_PROGRAM: &str = "cedar_ember";
const BETA: &str = "oauth-2025-04-20";
const SIGN_IN: &str = "Run `claude` in a terminal and sign in with /login.";

/// What Claude Code's sign-in says about the account.
#[derive(Clone, Debug, PartialEq)]
pub struct Credentials {
    pub token: String,
    /// When the access token expires (Unix ms); 0 when unknown.
    pub expires_ms: u64,
    pub plan: Option<String>,
}

/// Reads `.credentials.json` (the `claudeAiOauth` entry).
pub fn parse_credentials(json: &str) -> Option<Credentials> {
    let value: Value = sonic_rs::from_str(json).ok()?;
    let oauth = value.get("claudeAiOauth")?;
    let token = oauth.get("accessToken")?.as_str()?.trim().to_owned();
    if token.is_empty() {
        return None;
    }
    Some(Credentials {
        token,
        expires_ms: oauth.get("expiresAt").and_then(|v| v.as_f64()).map(|v| v as u64).unwrap_or(0),
        plan: plan_name(
            oauth.get("subscriptionType").and_then(|v| v.as_str()),
            oauth.get("rateLimitTier").and_then(|v| v.as_str()),
        ),
    })
}

/// `max` + `default_claude_max_20x` → `Max 20x`; `pro` → `Pro`.
pub fn plan_name(subscription: Option<&str>, tier: Option<&str>) -> Option<String> {
    if let Some(tier) = tier {
        for (marker, name) in [("max_20x", "Max 20x"), ("max_5x", "Max 5x")] {
            if tier.contains(marker) {
                return Some(name.to_owned());
            }
        }
    }
    subscription.filter(|s| !s.is_empty() && *s != "null").map(humanize_id)
}

/// The configuration folder of an instance's environment.
pub fn config_dir(env: &[(String, String)]) -> Option<PathBuf> {
    match env.iter().rev().find(|(k, _)| k == "CLAUDE_CONFIG_DIR") {
        Some((_, dir)) if !dir.trim().is_empty() => Some(PathBuf::from(dir.trim())),
        _ => dirs::home_dir().map(|h| h.join(".claude")),
    }
}

fn env_value<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
    env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str()).filter(|v| !v.trim().is_empty())
}

/// The sign-in an instance with `env` runs under. Blocking (file and
/// keychain reads): call off the engine thread.
pub fn credentials(env: &[(String, String)], now_ms: u64) -> Result<Credentials, ReadError> {
    if let Some(token) = env_value(env, "CLAUDE_CODE_OAUTH_TOKEN") {
        return Ok(Credentials { token: token.trim().to_owned(), expires_ms: 0, plan: None });
    }
    let process_env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let uses = |name: &str| env_value(env, name).is_some() || process_env(name).is_some();
    let dir = config_dir(env);
    let stored = dir.as_deref().and_then(stored_credentials);
    let found = match stored {
        Some(found) => found,
        None if uses("ANTHROPIC_API_KEY") || uses("CLAUDE_CODE_USE_BEDROCK") || uses("CLAUDE_CODE_USE_VERTEX") => {
            return Err(ReadError::no_plan("Uses an API key or a cloud provider: no plan limits."));
        }
        None => return Err(ReadError::no_plan(format!("Not signed in to a Claude plan. {SIGN_IN}"))),
    };
    if found.expires_ms > 0 && found.expires_ms <= now_ms {
        // Claude Code renews it the next time it runs; until then, wait.
        return Err(ReadError {
            status: QuotaStatus::Unavailable("The sign-in expired. Claude Code renews it the next time it runs.".into()),
            retry_after: None,
            transient: true,
        });
    }
    Ok(found)
}

fn stored_credentials(dir: &Path) -> Option<Credentials> {
    #[cfg(target_os = "macos")]
    if let Some(found) = keychain(dir) {
        return Some(found);
    }
    let text = std::fs::read_to_string(dir.join(".credentials.json")).ok()?;
    parse_credentials(&text)
}

/// The macOS keychain item Claude Code writes: `Claude Code-credentials`
/// for the default folder, with a short hash of the folder for others.
#[cfg(target_os = "macos")]
pub(crate) fn keychain_service(dir: &Path) -> String {
    let default = dirs::home_dir().map(|h| h.join(".claude"));
    if default.as_deref() == Some(dir) {
        "Claude Code-credentials".to_owned()
    } else {
        let digest = ring::digest::digest(&ring::digest::SHA256, dir.to_string_lossy().as_bytes());
        let hex: String = digest.as_ref().iter().take(4).map(|b| format!("{b:02x}")).collect();
        format!("Claude Code-credentials-{hex}")
    }
}

#[cfg(target_os = "macos")]
fn keychain(dir: &Path) -> Option<Credentials> {
    let service = keychain_service(dir);
    let output = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", &service, "-w"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    output.status.success().then(|| parse_credentials(String::from_utf8_lossy(&output.stdout).trim())).flatten()
}

/// The windows of a `/api/oauth/usage` response.
pub fn parse_usage(json: &str) -> Result<Vec<QuotaWindow>, String> {
    let value: Value = sonic_rs::from_str(json).map_err(|e| format!("Claude's usage answer was unreadable: {e}"))?;
    let object = value.as_object().ok_or("Claude's usage answer was not an object.")?;
    let mut windows = Vec::new();
    for (key, entry) in object.iter() {
        let named = key == "five_hour" || key == "seven_day" || key.starts_with("seven_day_");
        if !named || entry.is_null() || key == "seven_day_breakdown" {
            continue;
        }
        let Some(percent) = entry.get("utilization").and_then(|v| v.as_f64()) else { continue };
        let used = (percent / 100.0).clamp(0.0, 1.0) as f32;
        let resets_ms = entry.get("resets_at").and_then(|v| v.as_str()).map(timestamp_ms).unwrap_or(0);
        let locked = entry.get("locked_reason").is_some_and(|v| !v.is_null());
        windows.push(QuotaWindow { window: key.to_owned(), utilization: Some(used), resets_ms, rejected: locked || used >= 1.0 });
    }
    // Model-scoped weekly limits that are in force, when not named above.
    if let Some(limits) = value.get("limits").and_then(|v| v.as_array()) {
        for limit in limits.iter() {
            let active = limit.get("is_active").and_then(|v| v.as_bool()).unwrap_or(false);
            let model = limit.get("scope").and_then(|s| s.get("model")).and_then(|m| m.get("display_name")).and_then(|v| v.as_str());
            let (Some(model), true) = (model, active) else { continue };
            if limit.get("group").and_then(|v| v.as_str()) != Some("weekly") {
                continue;
            }
            let id = format!("seven_day_{}", model.to_lowercase().replace(' ', "_"));
            if windows.iter().any(|w| w.window == id) {
                continue;
            }
            let Some(percent) = limit.get("percent").and_then(|v| v.as_f64()) else { continue };
            let used = (percent / 100.0).clamp(0.0, 1.0) as f32;
            let resets_ms = limit.get("resets_at").and_then(|v| v.as_str()).map(timestamp_ms).unwrap_or(0);
            windows.push(QuotaWindow { window: id, utilization: Some(used), resets_ms, rejected: used >= 1.0 });
        }
    }
    // Shortest first: the five-hour window, then the weekly ones.
    windows.sort_by_key(|w| (describe_window(&w.window).1 == 0, describe_window(&w.window).1, w.window.clone()));
    Ok(windows)
}

/// The kinds of reset, as Claude Code groups them.
const RESET_KINDS: [(&str, &str, &str); 4] = [
    ("session", "5-hour reset", "Refills your 5-hour limit."),
    ("weekly", "Weekly reset", "Refills your weekly limit."),
    ("model", "Model reset", "Refills a model’s own allowance and gives back what it used of your weekly limit."),
    ("full", "Full reset", "Refills your 5-hour and weekly limits."),
];

/// A grant id as Claude writes them (it goes into a request body).
fn valid_credit(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Banked resets from the `cedar_ember` block of a usage answer; `None`
/// when the account isn't eligible or the block is missing. Paused,
/// unusable and expired grants don't count.
pub fn parse_resets(json: &str, now_ms: u64) -> Option<ResetCredits> {
    struct Grant {
        id: String,
        left: u32,
        expires_ms: u64,
        kind: &'static str,
    }
    let value: Value = sonic_rs::from_str(json).ok()?;
    let block = value.get("cedar_ember")?;
    if !block.get("eligible").and_then(|v| v.as_bool()).unwrap_or(false) {
        return None;
    }
    let next_id = block.get("next_grant_id").and_then(|v| v.as_str()).map(str::to_owned);
    let mut grants = Vec::new();
    if let Some(list) = block.get("grants").and_then(|g| g.as_array()) {
        for raw in list.iter() {
            let Some(id) = raw.get("id").and_then(|v| v.as_str()).filter(|id| valid_credit(id)) else { continue };
            let left = raw.get("resets_left").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let paused = raw.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
            let usable = raw.get("usable_now").and_then(|v| v.as_bool()).unwrap_or(false);
            let expires_ms = raw.get("ends_at").and_then(|v| v.as_str()).map(timestamp_ms).unwrap_or(0);
            if paused || !usable || (expires_ms != 0 && expires_ms <= now_ms) {
                continue;
            }
            let clears: Vec<String> = raw
                .get("clears")
                .and_then(|c| c.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            let kind = if raw.get("gives_back_weekly").and_then(|v| v.as_bool()).unwrap_or(false) {
                "model"
            } else {
                match raw.get("type").and_then(|v| v.as_str()) {
                    Some("session") => "session",
                    Some("weekly") => "weekly",
                    Some("full") => "full",
                    _ => {
                        let session = clears.iter().any(|c| c == "five_hour");
                        let other = clears.iter().any(|c| c != "five_hour");
                        match (session, other) {
                            (true, false) => "session",
                            (false, true) => "weekly",
                            _ => "full",
                        }
                    }
                }
            };
            grants.push(Grant { id: id.to_owned(), left, expires_ms, kind });
        }
    }
    let next = grants.iter().find(|g| Some(&g.id) == next_id.as_ref());
    let options: Vec<ResetOption> = RESET_KINDS
        .iter()
        .filter_map(|(kind, label, description)| {
            let of_kind: Vec<&Grant> = grants.iter().filter(|g| g.kind == *kind && g.left > 0).collect();
            let first = of_kind.first()?;
            Some(ResetOption {
                credit: first.id.clone(),
                label: (*label).to_owned(),
                description: (*description).to_owned(),
                available: of_kind.iter().map(|g| g.left).sum(),
                expires_ms: first.expires_ms,
            })
        })
        .collect();
    Some(ResetCredits {
        available: if next.is_some() { grants.iter().map(|g| g.left).sum() } else { 0 },
        next_expires_ms: next.map_or(0, |g| g.expires_ms),
        options: if next.is_some() { options } else { Vec::new() },
    })
}

/// What redeeming a reset answered, as interface copy.
pub fn reset_outcome(status: u16, body: &str) -> Result<String, String> {
    match status {
        401 | 403 => return Err(format!("Claude didn’t accept the sign-in. {SIGN_IN}")),
        429 => return Err("Claude is limiting resets right now. Try again soon.".into()),
        200..=299 => {}
        status => return Err(format!("Claude couldn’t redeem the reset (it answered {status}).")),
    }
    let value: Value = sonic_rs::from_str(body).map_err(|_| "Claude’s answer was unreadable.".to_owned())?;
    match value.get("result").and_then(|v| v.as_str()) {
        Some("reset") => Ok("Reset used: the limit is refilled.".into()),
        Some("not_limited") => Ok("Nothing to reset: the account isn’t limited now, so the reset stays banked.".into()),
        Some("already_used") => Ok("That reset was already used.".into()),
        Some("ineligible") => Err("This account has no reset to use.".into()),
        Some("cooldown") => Err("Resets are cooling down. Try again later.".into()),
        _ => Err("Claude couldn’t confirm the reset. If you’re still limited in a moment, try again.".into()),
    }
}

/// The organization an instance's sign-in belongs to: `oauthAccount.
/// organizationUuid` in `.claude.json` (in the instance's folder, or the
/// home folder for the default one). Blocking.
pub fn organization(env: &[(String, String)]) -> Option<String> {
    let path = match env.iter().rev().find(|(k, _)| k == "CLAUDE_CONFIG_DIR") {
        Some((_, dir)) if !dir.trim().is_empty() => PathBuf::from(dir.trim()).join(".claude.json"),
        _ => dirs::home_dir()?.join(".claude.json"),
    };
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = sonic_rs::from_str(&text).ok()?;
    let org = value.get("oauthAccount")?.get("organizationUuid")?.as_str()?.trim().to_owned();
    (!org.is_empty() && org.len() <= 64 && org.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then_some(org)
}

/// Redeems the banked reset `credit`. `request` is the claim's
/// idempotency key: the same one again claims the same reset.
pub async fn use_reset(env: Vec<(String, String)>, credit: String, request: String) -> Result<String, String> {
    if !valid_credit(&credit) || request.is_empty() || !request.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err("That reset isn’t one Claude listed.".into());
    }
    let now = now_ms();
    let (creds, org) = tokio::task::spawn_blocking(move || (credentials(&env, now), organization(&env)))
        .await
        .map_err(|e| e.to_string())?;
    let creds = creds.map_err(|e| match e.status {
        QuotaStatus::NoPlan(m) | QuotaStatus::Unavailable(m) => m,
        _ => SIGN_IN.to_owned(),
    })?;
    let org = org.ok_or_else(|| format!("Claude Code’s account file doesn’t name an organization. {SIGN_IN}"))?;
    let url = format!("{API_BASE}/api/organizations/{org}/reset_rate_limits");
    let body = format!(r#"{{"program":"{RESET_PROGRAM}","grant_id":"{credit}","request_id":"{request}"}}"#);
    let headers = [
        ("authorization", format!("Bearer {}", creds.token)),
        ("anthropic-beta", BETA.to_owned()),
        ("content-type", "application/json".to_owned()),
        ("accept", "application/json".to_owned()),
    ];
    let response = crate::forge::http::send("POST", &url, &headers, Some(body.into_bytes())).await.map_err(|e| e.to_string())?;
    reset_outcome(response.status, &String::from_utf8_lossy(&response.body))
}

fn timestamp_ms(text: &str) -> u64 {
    text.parse::<jiff::Timestamp>().map(|t| t.as_millisecond().max(0) as u64).unwrap_or(0)
}

/// Reads an instance's limits. `env` is the instance's environment.
pub async fn read(env: Vec<(String, String)>) -> Result<Reading, ReadError> {
    let now = now_ms();
    let creds = tokio::task::spawn_blocking(move || credentials(&env, now))
        .await
        .map_err(|e| ReadError::transient(e.to_string()))??;
    let headers = [
        ("authorization", format!("Bearer {}", creds.token)),
        ("anthropic-beta", BETA.to_owned()),
        ("accept", "application/json".to_owned()),
    ];
    let response =
        crate::forge::http::send("GET", USAGE_WITH_RESETS_URL, &headers, None).await.map_err(|e| ReadError::transient(e.to_string()))?;
    match response.status {
        200 => {
            let text = String::from_utf8_lossy(&response.body);
            let windows = parse_usage(&text).map_err(ReadError::transient)?;
            Ok(Reading { windows, plan: creds.plan, resets: parse_resets(&text, now_ms()) })
        }
        401 | 403 => Err(ReadError {
            status: QuotaStatus::Unavailable(format!("Claude didn’t accept the sign-in. {SIGN_IN}")),
            retry_after: None,
            transient: true,
        }),
        429 => Err(ReadError {
            retry_after: response.retry_after,
            ..ReadError::transient("Claude asked Orbit to check less often; it tries again later.")
        }),
        status => Err(ReadError::transient(format!("Claude’s usage service answered {status}."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: &str = include_str!("../../tests/fixtures/usage/claude_oauth_usage.json");
    const BUSY: &str = include_str!("../../tests/fixtures/usage/claude_oauth_usage_busy.json");
    const CREDENTIALS: &str = include_str!("../../tests/fixtures/usage/claude_credentials.json");

    #[test]
    fn a_recorded_answer_reads_as_windows() {
        // Recorded from the endpoint: no five-hour window open yet, weekly
        // at 31 %, and a model-scoped weekly limit that is not in force.
        let windows = parse_usage(LIVE).unwrap();
        assert_eq!(windows.len(), 1, "{windows:?}");
        let weekly = &windows[0];
        assert_eq!(weekly.window, "seven_day");
        assert_eq!(weekly.utilization, Some(0.31));
        assert_eq!(weekly.resets_ms, 1_796_119_200_489);
        assert!(!weekly.rejected);
    }

    #[test]
    fn open_windows_scoped_limits_and_a_full_window() {
        let windows = parse_usage(BUSY).unwrap();
        let ids: Vec<&str> = windows.iter().map(|w| w.window.as_str()).collect();
        assert_eq!(ids, ["five_hour", "seven_day", "seven_day_fable", "seven_day_opus"]);
        assert_eq!(windows[0].utilization, Some(1.0));
        assert!(windows[0].rejected, "a full window refuses requests");
        assert_eq!(windows[2].utilization, Some(0.12), "an active scoped limit from `limits`");
        assert!(parse_usage("[]").is_err());
        assert!(parse_usage("{").is_err());
    }

    #[test]
    fn banked_resets_group_by_kind_and_skip_what_cant_be_used() {
        const NOW: u64 = 1_796_000_000_000;
        let json = r#"{
            "five_hour": null,
            "cedar_ember": {
                "eligible": true,
                "next_grant_id": "g_week",
                "grants": [
                    {"id": "g_week", "resets_left": 2, "usable_now": true, "ends_at": "2026-12-20T00:00:00Z", "clears": ["seven_day"]},
                    {"id": "g_5h", "resets_left": 1, "usable_now": true, "type": "session"},
                    {"id": "g_model", "resets_left": 1, "usable_now": true, "gives_back_weekly": true},
                    {"id": "g_paused", "resets_left": 4, "usable_now": true, "paused": true},
                    {"id": "g_old", "resets_left": 4, "usable_now": true, "ends_at": "2020-01-01T00:00:00Z"},
                    {"id": "BAD ID", "resets_left": 9, "usable_now": true}
                ]
            }
        }"#;
        let resets = parse_resets(json, NOW).unwrap();
        assert_eq!(resets.available, 4);
        assert!(resets.next_expires_ms > NOW);
        let options: Vec<(&str, &str, u32)> = resets.options.iter().map(|o| (o.label.as_str(), o.credit.as_str(), o.available)).collect();
        assert_eq!(options, [("5-hour reset", "g_5h", 1), ("Weekly reset", "g_week", 2), ("Model reset", "g_model", 1)]);
        assert_eq!(parse_resets(r#"{"cedar_ember":{"eligible":false}}"#, NOW), None);
        assert_eq!(parse_resets(r#"{"five_hour":null}"#, NOW), None);
        // Without the next grant among the usable ones, nothing is offered.
        let none = parse_resets(r#"{"cedar_ember":{"eligible":true,"next_grant_id":"gone","grants":[]}}"#, NOW).unwrap();
        assert_eq!((none.available, none.options.len()), (0, 0));
    }

    #[test]
    fn redeeming_a_reset_says_what_happened() {
        assert!(reset_outcome(200, r#"{"result":"reset"}"#).unwrap().starts_with("Reset used"));
        assert!(reset_outcome(200, r#"{"result":"not_limited"}"#).unwrap().contains("stays banked"));
        assert!(reset_outcome(200, r#"{"result":"cooldown"}"#).unwrap_err().contains("cooling down"));
        assert!(reset_outcome(200, r#"{"result":"unavailable"}"#).unwrap_err().contains("try again"));
        assert!(reset_outcome(401, "").unwrap_err().contains("sign-in"));
        assert!(reset_outcome(429, "").unwrap_err().contains("Try again soon"));
    }

    #[test]
    fn the_organization_comes_from_the_instances_account_file() {
        let dir = tempfile::tempdir().unwrap();
        let env = vec![("CLAUDE_CONFIG_DIR".to_owned(), dir.path().display().to_string())];
        assert_eq!(organization(&env), None);
        std::fs::write(dir.path().join(".claude.json"), r#"{"oauthAccount":{"organizationUuid":"6f1c-42"}}"#).unwrap();
        assert_eq!(organization(&env).as_deref(), Some("6f1c-42"));
        std::fs::write(dir.path().join(".claude.json"), r#"{"oauthAccount":{"organizationUuid":"../x"}}"#).unwrap();
        assert_eq!(organization(&env), None, "only an id goes into the address");
    }

    #[test]
    fn credentials_name_the_plan_and_never_need_more_than_the_token() {
        let creds = parse_credentials(CREDENTIALS).unwrap();
        assert_eq!(creds.token, "sk-ant-oat01-fixture");
        assert_eq!(creds.expires_ms, 1_796_000_000_000);
        assert_eq!(creds.plan.as_deref(), Some("Max 20x"));
        assert_eq!(plan_name(Some("pro"), None).as_deref(), Some("Pro"));
        assert_eq!(plan_name(Some("max"), Some("default_claude_max_5x")).as_deref(), Some("Max 5x"));
        assert_eq!(plan_name(None, None), None);
        assert_eq!(parse_credentials(r#"{"claudeAiOauth":{"accessToken":""}}"#), None);
        assert_eq!(parse_credentials("{}"), None);
    }

    #[test]
    fn the_sign_in_comes_from_the_instances_folder() {
        let dir = tempfile::tempdir().unwrap();
        let env = vec![("CLAUDE_CONFIG_DIR".to_owned(), dir.path().display().to_string())];
        assert_eq!(config_dir(&env).as_deref(), Some(dir.path()));
        let err = credentials(&env, 0).unwrap_err();
        assert!(matches!(err.status, QuotaStatus::NoPlan(_)) || matches!(err.status, QuotaStatus::Unavailable(_)));
        std::fs::write(dir.path().join(".credentials.json"), CREDENTIALS).unwrap();
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(credentials(&env, 0).unwrap().plan.as_deref(), Some("Max 20x"));
            let expired = credentials(&env, 1_796_000_000_001).unwrap_err();
            assert!(expired.transient);
        }
        // A long-lived token in the instance's environment wins.
        let mut with_token = env.clone();
        with_token.push(("CLAUDE_CODE_OAUTH_TOKEN".into(), "tok".into()));
        assert_eq!(credentials(&with_token, 0).unwrap().token, "tok");
    }
}
