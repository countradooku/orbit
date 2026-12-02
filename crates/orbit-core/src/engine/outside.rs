//! Outside agents ([`OutsideCommand`]): their sign-ins with approval
//! levels, and the milestone feed they poll or subscribe to.
//!
//! Milestones are read off the events the engine emits ([`Orchestrator::
//! observe_milestones`], called before an event is applied, so the old
//! state is still at hand): a thread's turn ended or failed, an approval or
//! a question arrived, a workflow run started waiting or ended. The newest
//! [`MILESTONES_KEPT`] stay in memory. Subscriptions get each milestone
//! they want as a JSON POST, signed when they gave a secret, until their
//! lease ends or ten deliveries in a row fail.
//!
//! Sign-ins are kept in `<data>/agent-sign-ins.json` with their tokens as
//! BLAKE3 hashes, so the file never holds a usable token.

use std::collections::VecDeque;
use std::path::PathBuf;

use orbit_proto::*;
use serde::{Deserialize, Serialize};

use super::orchestrator::{CommandResult, Orchestrator};

const SIGN_INS_FILE: &str = "agent-sign-ins.json";
const DAY_MS: u64 = 24 * 3_600_000;
/// Deliveries that may fail in a row before a subscription is dropped.
const FAILURES_MAX: u32 = 10;
const SUBSCRIPTIONS_MAX: usize = 32;

/// A post a test caught: the address, the headers and the body.
pub(crate) type Post = (String, Vec<(String, String)>, String);

#[derive(Default)]
pub(crate) struct OutsideState {
    feed: VecDeque<Milestone>,
    seq: u64,
    subscriptions: Vec<(MilestoneSubscription, String)>,
    grants: Option<Vec<GrantRecord>>,
    /// Tests read the clock from here.
    pub(crate) clock: Option<u64>,
    /// Tests collect posts here instead of sending them.
    pub(crate) sent: Option<Vec<Post>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct GrantRecord {
    id: String,
    name: String,
    level: String,
    token_hash: String,
    created_ms: u64,
    expires_ms: u64,
    #[serde(default)]
    last_used_ms: u64,
}

impl GrantRecord {
    fn public(&self) -> AgentGrant {
        AgentGrant {
            id: self.id.clone(),
            name: self.name.clone(),
            level: AgentLevel::from_id(&self.level).unwrap_or_default(),
            created_ms: self.created_ms,
            expires_ms: self.expires_ms,
            last_used_ms: self.last_used_ms,
        }
    }
}

fn hash(token: &str) -> String {
    blake3::hash(token.trim().as_bytes()).to_hex().to_string()
}

/// `chars` random hex digits (from v4 UUIDs, which come from the
/// operating system's random source).
fn random_hex(chars: usize) -> String {
    let mut out = String::new();
    while out.len() < chars {
        out.push_str(&uuid::Uuid::new_v4().simple().to_string());
    }
    out.truncate(chars);
    out
}

/// Whether a subscription's address is one Orbit posts to: `https://`, or
/// plain `http://` only to this computer.
pub fn url_allowed(url: &str) -> Result<(), String> {
    let url = url.trim();
    if url.starts_with("https://") {
        return Ok(());
    }
    if let Some(rest) = url.strip_prefix("http://") {
        let host = rest.split(['/', '?']).next().unwrap_or_default();
        let host = host.rsplit_once(':').map(|(h, p)| if p.bytes().all(|b| b.is_ascii_digit()) { h } else { host }).unwrap_or(host);
        if matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
            return Ok(());
        }
        return Err("Plain http:// goes only to this computer (localhost); use https:// for anything else.".into());
    }
    Err("The address starts with https:// (or http://localhost).".into())
}

impl Orchestrator {
    fn outside_now(&self) -> u64 {
        self.outside.clock.unwrap_or_else(now_ms)
    }

    fn sign_ins_path(&self) -> PathBuf {
        self.store.dir().join(SIGN_INS_FILE)
    }

    fn grants(&mut self) -> &mut Vec<GrantRecord> {
        if self.outside.grants.is_none() {
            let list: Vec<GrantRecord> =
                std::fs::read_to_string(self.sign_ins_path()).ok().and_then(|t| sonic_rs::from_str(&t).ok()).unwrap_or_default();
            self.outside.grants = Some(list);
        }
        self.outside.grants.get_or_insert_default()
    }

    fn save_grants(&mut self) -> Result<(), String> {
        let text = sonic_rs::to_string_pretty(self.grants()).map_err(|e| e.to_string())?;
        let path = self.sign_ins_path();
        let tmp = path.with_extension("json.tmp");
        crate::private_fs::write(&tmp, text.as_bytes()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("Couldn't save the sign-ins: {e}"))
    }

    pub(crate) fn outside_command(&mut self, command: OutsideCommand) -> CommandResult {
        let now = self.outside_now();
        let reply = |r: OutsideReply| -> CommandResult { Ok(Reply::Host(HostReply::Outside(r))) };
        match command {
            OutsideCommand::Milestones { after, limit } => {
                let take = if limit == 0 { usize::MAX } else { limit as usize };
                let items = self.outside.feed.iter().filter(|m| m.seq > after).take(take).cloned().collect();
                reply(OutsideReply::Milestones { items, latest: self.outside.seq })
            }
            OutsideCommand::Subscribe { url, secret, kinds, lease_minutes } => {
                url_allowed(&url)?;
                self.outside.subscriptions.retain(|(s, _)| s.expires_ms > now);
                if self.outside.subscriptions.len() >= SUBSCRIPTIONS_MAX {
                    return Err(format!("This host already posts to {SUBSCRIPTIONS_MAX} addresses: end one first."));
                }
                let minutes = lease_minutes.clamp(1, LEASE_MAX_MINUTES) as u64;
                let subscription = MilestoneSubscription {
                    id: format!("sub_{}", random_hex(8)),
                    url: url.trim().to_owned(),
                    kinds: kinds.into_iter().map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()).collect(),
                    expires_ms: now + minutes * 60_000,
                    ..Default::default()
                };
                self.outside.subscriptions.push((subscription.clone(), secret));
                reply(OutsideReply::Subscription(subscription))
            }
            OutsideCommand::Renew { id, lease_minutes } => {
                let minutes = lease_minutes.clamp(1, LEASE_MAX_MINUTES) as u64;
                let found = self.outside.subscriptions.iter_mut().find(|(s, _)| s.id == id && s.expires_ms > now);
                let (s, _) = found.ok_or("That subscription has ended: subscribe again.")?;
                s.expires_ms = now + minutes * 60_000;
                let s = s.clone();
                reply(OutsideReply::Subscription(s))
            }
            OutsideCommand::Unsubscribe { id } => {
                let before = self.outside.subscriptions.len();
                self.outside.subscriptions.retain(|(s, _)| s.id != id);
                if self.outside.subscriptions.len() == before {
                    return Err("There is no such subscription.".into());
                }
                Ok(Reply::Done)
            }
            OutsideCommand::Subscriptions => {
                self.outside.subscriptions.retain(|(s, _)| s.expires_ms > now);
                reply(OutsideReply::Subscriptions(self.outside.subscriptions.iter().map(|(s, _)| s.clone()).collect()))
            }
            OutsideCommand::Grant { name, level } => {
                let name = name.trim();
                let name = if name.is_empty() { "Outside agent".to_owned() } else { name.chars().take(60).collect() };
                let token = format!("orbit_agt_{}", random_hex(24));
                let record = GrantRecord {
                    id: format!("agt_{}", random_hex(6)),
                    name,
                    level: level.id().to_owned(),
                    token_hash: hash(&token),
                    created_ms: now,
                    expires_ms: now + SIGN_IN_DAYS * DAY_MS,
                    last_used_ms: 0,
                };
                let grant = record.public();
                self.grants().push(record);
                self.save_grants()?;
                reply(OutsideReply::Granted { grant, token })
            }
            OutsideCommand::Grants => {
                let list = self.grants().iter().filter(|g| g.expires_ms > now).map(GrantRecord::public).collect();
                reply(OutsideReply::Grants(list))
            }
            OutsideCommand::Revoke { id } => {
                let grants = self.grants();
                let before = grants.len();
                grants.retain(|g| g.id != id);
                if grants.len() == before {
                    return Err("There is no such sign-in.".into());
                }
                self.save_grants()?;
                Ok(Reply::Done)
            }
            OutsideCommand::Check { token } => {
                let wanted = hash(&token);
                let grants = self.grants();
                let record = grants.iter_mut().find(|g| g.token_hash == wanted).ok_or("This sign-in was revoked or never existed: sign in again with `orbit mcp install`.")?;
                if record.expires_ms <= now {
                    return Err("This sign-in expired (they last 30 days): sign in again with `orbit mcp install`.".into());
                }
                // Saved at most once an hour, so checks stay cheap.
                let save = now.saturating_sub(record.last_used_ms) > 3_600_000;
                record.last_used_ms = now;
                let grant = record.public();
                if save {
                    let _ = self.save_grants();
                }
                reply(OutsideReply::Grant(grant))
            }
        }
    }

    // ── The feed ─────────────────────────────────────────────────────────

    /// Reads milestones off `event`; call before the event is applied.
    pub(crate) fn observe_milestones(&mut self, event: &Event) {
        let found: Vec<Milestone> = match event {
            Event::ThreadUpserted(new) => {
                if new.side && new.parent.is_none() {
                    // A workflow's agent thread: its run reports instead.
                    Vec::new()
                } else {
                    let old = self.store.thread(new.id);
                    thread_milestones(old, new)
                }
            }
            Event::WorkflowRun(run) => {
                let old = self.store.workflow_runs().get(run.id).map(|r| r.status.clone());
                run_milestones(old.as_ref(), run)
            }
            _ => Vec::new(),
        };
        for m in found {
            self.push_milestone(m);
        }
    }

    fn push_milestone(&mut self, mut m: Milestone) {
        self.outside.seq += 1;
        m.seq = self.outside.seq;
        m.at_ms = self.outside_now();
        self.outside.feed.push_back(m.clone());
        while self.outside.feed.len() > MILESTONES_KEPT {
            self.outside.feed.pop_front();
        }
        let now = m.at_ms;
        self.outside.subscriptions.retain(|(s, _)| s.expires_ms > now);
        let targets: Vec<(String, String, String)> =
            self.outside.subscriptions.iter().filter(|(s, _)| m.wanted(&s.kinds)).map(|(s, secret)| (s.id.clone(), s.url.clone(), secret.clone())).collect();
        if targets.is_empty() {
            return;
        }
        let body = milestone_json(&m);
        for (id, url, secret) in targets {
            let mut headers = vec![("content-type".to_owned(), "application/json".to_owned()), ("x-orbit-event".to_owned(), m.kind.clone())];
            if !secret.is_empty() {
                headers.push(("x-orbit-signature".to_owned(), format!("sha256={}", crate::automations::webhook::sign(&secret, body.as_bytes()))));
            }
            if let Some(sent) = self.outside.sent.as_mut() {
                sent.push((url, headers, body.clone()));
                continue;
            }
            let tx = self.internal_tx.clone();
            let body = body.clone();
            tokio::spawn(async move {
                let pairs: Vec<(&str, String)> = headers.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                let result = crate::forge::http::send("POST", &url, &pairs, Some(body.into_bytes())).await;
                let error = match result {
                    Ok(r) if (200..300).contains(&r.status) => None,
                    Ok(r) => Some(format!("HTTP {}", r.status)),
                    Err(e) => Some(e.to_string()),
                };
                use crossfire::BlockingTxTrait as _;
                let _ = tx.send(super::orchestrator::Internal::Run(Box::new(move |o: &mut Orchestrator| o.posted(&id, error))));
            });
        }
    }

    fn posted(&mut self, id: &str, error: Option<String>) {
        let Some(index) = self.outside.subscriptions.iter().position(|(s, _)| s.id == id) else { return };
        let (s, _) = &mut self.outside.subscriptions[index];
        match error {
            None => {
                s.failures = 0;
                s.last_error.clear();
            }
            Some(e) => {
                s.failures += 1;
                s.last_error = e;
                if s.failures >= FAILURES_MAX {
                    log::info!("outside agents: dropping subscription {} after {FAILURES_MAX} failed posts", s.url);
                    self.outside.subscriptions.remove(index);
                }
            }
        }
    }
}

fn thread_milestones(old: Option<&Thread>, new: &Thread) -> Vec<Milestone> {
    let base = |kind: &str, detail: String| Milestone {
        kind: kind.to_owned(),
        thread: Some(new.id),
        title: new.title.clone(),
        detail,
        ..Default::default()
    };
    let mut out = Vec::new();
    let Some(old) = old else {
        out.push(base("thread.created", String::new()));
        return out;
    };
    if old.status.is_busy() && !new.status.is_busy() {
        match &new.status {
            ThreadStatus::Failed { message } => out.push(base("turn.failed", message.clone())),
            ThreadStatus::Idle => out.push(base("turn.finished", String::new())),
            _ => {}
        }
    }
    for p in new.pending.iter().filter(|p| !old.pending.iter().any(|o| o.item == p.item)) {
        let (kind, detail) = match &p.request.kind {
            RequestKind::Question { question, .. } => ("question.asked", question.clone()),
            RequestKind::Command { command, .. } => ("approval.requested", command.clone()),
            other => ("approval.requested", request_word(other).to_owned()),
        };
        out.push(base(kind, detail));
    }
    out
}

fn request_word(kind: &RequestKind) -> &'static str {
    match kind {
        RequestKind::Question { .. } => "A question",
        RequestKind::Command { .. } => "A command",
        _ => "An approval",
    }
}

fn run_milestones(old: Option<&WorkflowStatus>, run: &WorkflowRun) -> Vec<Milestone> {
    if old == Some(&run.status) {
        return Vec::new();
    }
    let base = |kind: &str, detail: String| Milestone {
        kind: kind.to_owned(),
        run: Some(run.id),
        title: run.title.clone(),
        detail,
        ..Default::default()
    };
    match &run.status {
        WorkflowStatus::Waiting(q) => vec![base("workflow.waiting", q.title.clone())],
        WorkflowStatus::Paused(why) => vec![base("workflow.waiting", why.clone())],
        WorkflowStatus::Succeeded => vec![base("workflow.finished", String::new())],
        WorkflowStatus::Stopped(why) => vec![base("workflow.finished", why.clone())],
        WorkflowStatus::Failed(why) | WorkflowStatus::Cancelled(why) => vec![base("workflow.failed", why.clone())],
        WorkflowStatus::Running => Vec::new(),
    }
}

/// A milestone as JSON, for webhooks and the CLI.
pub fn milestone_json(m: &Milestone) -> String {
    let mut o = sonic_rs::Object::new();
    o.insert("seq", m.seq);
    o.insert("at_ms", m.at_ms);
    o.insert("kind", m.kind.as_str());
    o.insert("thread", m.thread.map(|t| sonic_rs::Value::from(t.to_string().as_str())).unwrap_or_default());
    o.insert("run", m.run.map(|r| sonic_rs::Value::from(r.to_string().as_str())).unwrap_or_default());
    o.insert("title", m.title.as_str());
    o.insert("detail", m.detail.as_str());
    sonic_rs::to_string(&o).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::url_allowed;

    #[test]
    fn subscriptions_post_over_https_or_to_this_computer() {
        assert!(url_allowed("https://example.com/hook").is_ok());
        assert!(url_allowed("http://localhost:8080/x").is_ok());
        assert!(url_allowed("http://127.0.0.1/x").is_ok());
        assert!(url_allowed("http://example.com/x").is_err());
        assert!(url_allowed("http://localhost.evil.com/x").is_err());
        assert!(url_allowed("ftp://x").is_err());
    }
}
