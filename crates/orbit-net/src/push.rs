//! Push notifications for paired devices ("Publish agent activity").
//!
//! Off until turned on at the computer itself (Settings › Hosts). A paired
//! device then registers ([`PushCommand::Register`]) how it is reached
//! (APNs, FCM or a UnifiedPush endpoint), what it wants, and a fresh key
//! only it and this host hold. From the engine's events the host makes
//! notices ([`Watcher`]): alerts when a turn finishes or fails and when an
//! agent asks for approval, a question's answer or input; Live Activity
//! states for running turns; and glances (waiting and running counts) for
//! widgets. Each is sealed for each device ([`orbit_relay::seal`]) and
//! handed to the relay (`orbit-relay`, self-hosted; see `docs/RELAY.md`),
//! or posted straight to a UnifiedPush endpoint when there is no relay. The
//! relay sees opaque blobs.
//!
//! Answers come back the other way: a notification's action, confirmed on
//! the device with Face ID or the fingerprint, is sealed by the device and
//! dropped in its mailbox on the relay; the host long-polls its inbox,
//! opens each answer with that device's key, acts on it once (a nonce) if
//! it is recent, and resolves the request as `Notification · <device>`
//! (the guard's rules for remote origins apply).
//!
//! Registrations live in `<data>/push.json` (owner-only), apart from
//! `share.json`; revoking a device forgets its registration.
//!
//! **Webhooks held while the host is offline.** With a relay set up, the
//! host also opens a webhook drop box for each automation's webhook
//! ([`webhook_box`]: derived from the hook's token, so the relay never
//! sees the token). A forge pointed at the box's address
//! ([`webhook_drop_url`]) delivers to the relay, which holds what arrives
//! while this computer is off (7 days, 500 per host). The host long-polls
//! the webhook inbox and hands each delivery to the automation exactly as
//! if it had reached `/hooks/<token>` (signature, filters, dedupe and
//! coalescing apply), then acknowledges it.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use orbit_proto::*;
use orbit_relay::api::{PushKind, PushRequest, Target};
use orbit_relay::payload::{self, Alert, AlertAction, AlertKind, AnswerReply, Glance, GlanceLimit, GlanceThread, LivePhase, LiveState, Notice};
use orbit_relay::seal::PushKey;
use serde::{Deserialize, Serialize};

use crate::Update;
use crate::state::ClientState;

/// The file in the host's data folder.
pub const FILE: &str = "push.json";
/// A running turn's Live Activity is updated at most this often (a phase
/// change goes at once).
pub const LIVE_EVERY_MS: u64 = 15_000;
/// Glances go at most this often, unless more requests wait.
pub const GLANCE_EVERY_MS: u64 = 60_000;
/// How long a service keeps an alert for a device that is off.
const ALERT_TTL_S: u32 = 24 * 3600;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PushFile {
    /// "Publish agent activity".
    pub enabled: bool,
    pub relay_url: String,
    /// The relay's host token (owner-only file; never sent to clients).
    pub relay_token: String,
    pub devices: Vec<PushTarget>,
}

/// A device that registered for push.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushTarget {
    /// The paired device's id (`share.json`).
    pub device: String,
    #[serde(default)]
    pub name: String,
    pub to: Target,
    /// The sealing key, URL-safe base64.
    pub key: String,
    #[serde(default = "all_alerts")]
    pub alerts: u8,
    #[serde(default)]
    pub live: bool,
    #[serde(default)]
    pub live_start_token: String,
    /// Thread → the APNs token of the Live Activity the device runs for it.
    #[serde(default)]
    pub live_tokens: HashMap<u64, String>,
    #[serde(default)]
    pub glance: bool,
    /// The drop box id for its answers on the relay.
    #[serde(default)]
    pub mailbox: String,
    #[serde(default)]
    pub registered_ms: u64,
    #[serde(default)]
    pub last_push_ms: u64,
    #[serde(default)]
    pub error: String,
}

fn all_alerts() -> u8 {
    push_alerts::ALL
}

impl PushFile {
    pub fn load(data_dir: &Path) -> Self {
        std::fs::read_to_string(data_dir.join(FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// Saves owner-only.
    pub fn save(&self, data_dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        crate::endpoint::write_private(&data_dir.join(FILE), &text)
    }

    pub fn status(&self, error: Option<String>, asking: Option<&str>) -> PushStatus {
        let mailbox = asking
            .and_then(|id| self.devices.iter().find(|d| d.device == id))
            .filter(|d| !d.mailbox.is_empty() && !self.relay_url.is_empty())
            .map(|d| mailbox_url(&self.relay_url, &d.mailbox))
            .unwrap_or_default();
        PushStatus {
            enabled: self.enabled,
            relay_url: self.relay_url.clone(),
            has_token: !self.relay_token.is_empty(),
            error,
            devices: self
                .devices
                .iter()
                .map(|d| PushDevice {
                    id: d.device.clone(),
                    name: d.name.clone(),
                    service: match d.to {
                        Target::Apns { .. } => "APNs",
                        Target::Fcm { .. } => "FCM",
                        Target::UnifiedPush { .. } => "UnifiedPush",
                    }
                    .into(),
                    alerts: d.alerts,
                    live: d.live,
                    glance: d.glance,
                    last_push_ms: d.last_push_ms,
                    error: d.error.clone(),
                })
                .collect(),
            mailbox,
        }
    }
}

/// Where a device drops its answers.
pub fn mailbox_url(relay: &str, mailbox: &str) -> String {
    format!("{}/v1/drop/{mailbox}", relay.trim_end_matches('/'))
}

/// The relay drop box of the webhook with `token`: 32 hex characters of a
/// SHA-256 of the token, so the box's address doesn't give the hook's own
/// address away, and a rotated token gets a new box.
pub fn webhook_box(token: &str) -> String {
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(format!("orbit-webhook-box:{token}").as_bytes());
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// Where a forge posts to have the relay hold deliveries for the webhook
/// with `token` while this computer is offline.
pub fn webhook_drop_url(relay: &str, token: &str) -> String {
    mailbox_url(relay, &webhook_box(token))
}

/// The tokens of the automations' webhooks, sorted.
pub fn webhook_tokens(automations: &[Automation]) -> Vec<String> {
    let mut tokens: Vec<String> = automations
        .iter()
        .flat_map(|a| a.spec.triggers.iter())
        .filter_map(|t| match t {
            Trigger::Webhook(hook) if !hook.token.is_empty() => Some(hook.token.clone()),
            _ => None,
        })
        .collect();
    tokens.sort();
    tokens.dedup();
    tokens
}

/// A delivery the relay held, as the webhook listener would have read it:
/// a POST to `/hooks/<token>` with the headers the relay kept, and when
/// the relay received it (`x-orbit-relay-received-ms`).
pub fn held_request(token: &str, item: &orbit_relay::api::InboxItem) -> Option<WebhookRequest> {
    let body = orbit_relay::seal::unb64(&item.body).ok()?;
    let mut headers: Vec<(String, String)> = item.headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect();
    headers.retain(|(k, _)| k != "x-orbit-relay-received-ms");
    headers.push(("x-orbit-relay-received-ms".to_owned(), item.at_ms.to_string()));
    Some(WebhookRequest { method: "POST".into(), path: format!("/hooks/{token}"), query: String::new(), headers, body })
}

/// The relay's form of a registration's service.
pub fn target_of(service: &PushService) -> Result<Target, String> {
    Ok(match service {
        PushService::Apns { token, topic, sandbox } => {
            if token.is_empty() || topic.is_empty() {
                return Err("An APNs registration needs the device token and the app's bundle id.".into());
            }
            Target::Apns { token: token.clone(), topic: topic.clone(), sandbox: *sandbox }
        }
        PushService::Fcm { token } if !token.is_empty() => Target::Fcm { token: token.clone() },
        PushService::Fcm { .. } => return Err("An FCM registration needs the device's token.".into()),
        PushService::UnifiedPush { endpoint } => {
            let lower = endpoint.to_ascii_lowercase();
            let loopback = lower.starts_with("http://127.0.0.1") || lower.starts_with("http://localhost");
            if !lower.starts_with("https://") && !loopback {
                return Err("A UnifiedPush endpoint must be an https:// address.".into());
            }
            Target::UnifiedPush { endpoint: endpoint.clone() }
        }
    })
}

fn alert_bit(kind: AlertKind) -> u8 {
    match kind {
        AlertKind::Finished => push_alerts::FINISHED,
        AlertKind::Failed => push_alerts::FAILED,
        AlertKind::Approval => push_alerts::APPROVAL,
        AlertKind::Question => push_alerts::QUESTION,
        AlertKind::Input => push_alerts::INPUT,
    }
}

/// The push a notice makes for one device, if it wants it. `started` says
/// whether a Live Activity for the thread was already started by push.
pub fn plan(target: &PushTarget, notice: &Notice, started: bool) -> Option<PushRequest> {
    let key = PushKey::from_base64(&target.key).ok()?;
    let blob = notice.seal(&key, &target.device).ok()?;
    let collapse = Some(notice.collapse_id());
    match notice {
        Notice::Alert(alert) => (target.alerts & alert_bit(alert.kind) != 0).then(|| PushRequest {
            to: target.to.clone(),
            kind: PushKind::Alert,
            blob,
            collapse,
            ttl_s: Some(ALERT_TTL_S),
            urgent: alert.kind.urgent(),
        }),
        Notice::Live(live) => {
            if !target.live {
                return None;
            }
            let end = live.phase.is_end();
            let (to, kind) = match &target.to {
                Target::Apns { topic, sandbox, .. } => match target.live_tokens.get(&live.thread) {
                    Some(token) => {
                        (Target::Apns { token: token.clone(), topic: topic.clone(), sandbox: *sandbox }, if end { PushKind::LiveEnd } else { PushKind::Live })
                    }
                    // No activity yet: start one, once, if the device can.
                    None if !end && !started && !target.live_start_token.is_empty() => (
                        Target::Apns { token: target.live_start_token.clone(), topic: topic.clone(), sandbox: *sandbox },
                        PushKind::LiveStart,
                    ),
                    None => return None,
                },
                other => (other.clone(), if end { PushKind::LiveEnd } else { PushKind::Live }),
            };
            Some(PushRequest { to, kind, blob, collapse, ttl_s: Some(if end { 3600 } else { 600 }), urgent: live.phase == LivePhase::NeedsYou || end })
        }
        Notice::Glance(_) => target.glance.then(|| PushRequest {
            to: target.to.clone(),
            kind: PushKind::Background,
            blob,
            collapse,
            ttl_s: Some(3600),
            urgent: false,
        }),
    }
}

/// The decision an answer from a notification stands for.
pub fn decision_for(request: &AgentRequest, reply: &AnswerReply) -> Result<Decision, String> {
    let question = match &request.kind {
        RequestKind::Question { options, .. } => Some(options),
        _ => None,
    };
    Ok(match (reply, question) {
        (AnswerReply::Allow, None) => Decision::Allow,
        (AnswerReply::AllowAlways, None) => Decision::AllowAlways,
        (AnswerReply::Deny, None) => Decision::Deny { feedback: String::new() },
        (AnswerReply::Option { index }, Some(options)) => {
            let option = options.get(*index as usize).ok_or("That option isn't offered any more.")?;
            Decision::Answer { text: option.label.clone() }
        }
        (AnswerReply::Text { text }, Some(_)) if !text.trim().is_empty() => Decision::Answer { text: text.trim().to_owned() },
        (AnswerReply::Deny, Some(_)) => Decision::Cancel,
        _ => return Err("That answer doesn't fit the request.".into()),
    })
}

/// What a glance shows: waiting, running, the threads listed, and each
/// account's tightest limit (label, percent used in steps of 10).
type GlanceKey = (u32, u32, Vec<(u64, LivePhase)>, Vec<(String, u8)>);

/// A running turn, as the watcher follows it.
#[derive(Clone, Debug, Default)]
struct Turn {
    started_ms: u64,
    step: String,
    answer: String,
    /// The state last sent, and when.
    sent: Option<(LivePhase, String, u32)>,
    sent_ms: u64,
}

/// Turns the engine's updates into notices. Pure: no I/O, the clock passed
/// in, so it is tested on its own.
pub struct Watcher {
    pub host: String,
    pub state: ClientState,
    /// Requests already announced (or pending before we looked).
    known: HashSet<RequestId>,
    turns: HashMap<ThreadId, Turn>,
    glance_sent: Option<GlanceKey>,
    glance_ms: u64,
}

impl Watcher {
    pub fn new(host: impl Into<String>) -> Self {
        Self { host: host.into(), state: ClientState::default(), known: HashSet::new(), turns: HashMap::new(), glance_sent: None, glance_ms: 0 }
    }

    /// Turns are running: [`tick`](Self::tick) has throttled updates to send.
    pub fn busy(&self) -> bool {
        !self.turns.is_empty() || self.glance_sent.as_ref().is_some_and(|g| *g != self.glance_now())
    }

    pub fn apply(&mut self, updates: Vec<Update>, now: u64) -> Vec<Notice> {
        let mut out = Vec::new();
        for update in updates {
            match update {
                Update::Events(envs) => {
                    for env in envs {
                        let reaction = match &env.event {
                            Event::ThreadUpserted(t) => Some((t.id, None)),
                            Event::ItemUpserted { thread, item } => Some((*thread, Some(item.clone()))),
                            Event::ThreadRemoved(id) => {
                                if let Some(turn) = self.turns.remove(id) {
                                    let title = self.state.threads.get(id).map(title_of).unwrap_or_default();
                                    out.push(self.live(*id, &title, &turn, LivePhase::Stopped, now));
                                }
                                None
                            }
                            _ => None,
                        };
                        self.state.apply(vec![Update::Events(vec![env])]);
                        match reaction {
                            Some((thread, Some(item))) => self.on_item(thread, *item, now, &mut out),
                            Some((thread, None)) => self.on_thread(thread, now, &mut out),
                            None => {}
                        }
                    }
                }
                other => {
                    if let Update::Reset(snapshot) = &other {
                        // What was pending or running before we looked is not news.
                        for t in &snapshot.threads {
                            self.known.extend(t.pending.iter().map(|p| p.request.id));
                            if t.status.is_busy() {
                                self.turns.entry(t.id).or_insert(Turn { started_ms: t.updated_ms, ..Turn::default() });
                            }
                        }
                    }
                    self.state.apply(vec![other]);
                }
            }
        }
        self.glance(now, &mut out);
        out
    }

    /// Sends what throttling held back.
    pub fn tick(&mut self, now: u64) -> Vec<Notice> {
        let mut out = Vec::new();
        let ids: Vec<ThreadId> = self.turns.keys().copied().collect();
        for id in ids {
            self.update_live(id, now, false, &mut out);
        }
        self.glance(now, &mut out);
        out
    }

    fn on_thread(&mut self, id: ThreadId, now: u64, out: &mut Vec<Notice>) {
        let Some(thread) = self.state.threads.get(&id).cloned() else { return };
        let fresh: Vec<PendingRequest> = thread.pending.iter().filter(|p| !self.known.contains(&p.request.id)).cloned().collect();
        for pending in &fresh {
            self.known.insert(pending.request.id);
            out.push(Notice::Alert(request_alert(&self.host, &thread, &pending.request, now)));
        }
        match &thread.status {
            ThreadStatus::Starting | ThreadStatus::Running | ThreadStatus::Waiting if !self.turns.contains_key(&id) => {
                self.turns.insert(id, Turn { started_ms: now, ..Turn::default() });
                self.update_live(id, now, true, out);
            }
            ThreadStatus::Failed { message } if self.turns.contains_key(&id) => {
                let turn = self.turns.remove(&id).unwrap_or_default();
                out.push(Notice::Alert(
                    Alert {
                        kind: AlertKind::Failed,
                        host: self.host.clone(),
                        thread: id.0,
                        title: title_of(&thread),
                        body: message.clone(),
                        request: None,
                        actions: Vec::new(),
                        at_ms: now,
                    }
                    .clipped(),
                ));
                out.push(self.live(id, &title_of(&thread), &turn, LivePhase::Failed, now));
            }
            _ => self.update_live(id, now, !fresh.is_empty(), out),
        }
    }

    fn on_item(&mut self, thread: ThreadId, item: Item, now: u64, out: &mut Vec<Notice>) {
        if let ItemBody::Request(request) = &item.body
            && request.resolution.is_some()
        {
            self.known.insert(request.id);
            self.update_live(thread, now, true, out);
            return;
        }
        let Some(turn) = self.turns.get_mut(&thread) else { return };
        match &item.body {
            ItemBody::Tool(tool) if item.status == ItemStatus::Streaming => {
                turn.step = doing(tool);
                self.update_live(thread, now, false, out);
            }
            ItemBody::Assistant { text } if !text.trim().is_empty() => turn.answer = text.clone(),
            ItemBody::TurnEnd(summary) => {
                let turn = self.turns.remove(&thread).unwrap_or_default();
                let title = self.state.threads.get(&thread).map(title_of).unwrap_or_default();
                let (phase, body) = if summary.interrupted {
                    (LivePhase::Stopped, "Stopped.".to_owned())
                } else {
                    let mut body = first_paragraph(&turn.answer);
                    if !summary.files.is_empty() {
                        let n = summary.files.len();
                        let line = format!("Changed {n} {}", if n == 1 { "file" } else { "files" });
                        body = if body.is_empty() { line } else { format!("{body}\n{line}") };
                    }
                    (LivePhase::Finished, if body.is_empty() { "Done.".to_owned() } else { body })
                };
                out.push(Notice::Alert(
                    Alert {
                        kind: AlertKind::Finished,
                        host: self.host.clone(),
                        thread: thread.0,
                        title: title.clone(),
                        body,
                        request: None,
                        actions: Vec::new(),
                        at_ms: now,
                    }
                    .clipped(),
                ));
                out.push(self.live(thread, &title, &turn, phase, now));
            }
            _ => {}
        }
    }

    fn phase_of(&self, id: ThreadId) -> LivePhase {
        match self.state.threads.get(&id) {
            Some(t) if !t.pending.is_empty() || t.status == ThreadStatus::Waiting => LivePhase::NeedsYou,
            _ => LivePhase::Working,
        }
    }

    fn live(&self, id: ThreadId, title: &str, turn: &Turn, phase: LivePhase, now: u64) -> Notice {
        let queued = self.state.threads.get(&id).map(|t| t.queued).unwrap_or(0);
        Notice::Live(LiveState {
            thread: id.0,
            title: payload::clip(title, payload::TITLE_MAX),
            phase,
            started_ms: turn.started_ms,
            step: if phase.is_end() { String::new() } else { turn.step.clone() },
            queued,
            ended_ms: phase.is_end().then_some(now),
        })
    }

    /// A running turn's state, when it changed; a phase change at once,
    /// anything else at most every [`LIVE_EVERY_MS`].
    fn update_live(&mut self, id: ThreadId, now: u64, force: bool, out: &mut Vec<Notice>) {
        let phase = self.phase_of(id);
        let queued = self.state.threads.get(&id).map(|t| t.queued).unwrap_or(0);
        let title = self.state.threads.get(&id).map(title_of).unwrap_or_default();
        let Some(turn) = self.turns.get(&id) else { return };
        let current = (phase, turn.step.clone(), queued);
        if turn.sent.as_ref() == Some(&current) {
            return;
        }
        let phase_changed = turn.sent.as_ref().is_none_or(|s| s.0 != phase);
        if !(force || phase_changed || now.saturating_sub(turn.sent_ms) >= LIVE_EVERY_MS) {
            return;
        }
        let notice = self.live(id, &title, turn, phase, now);
        if let Some(turn) = self.turns.get_mut(&id) {
            turn.sent = Some(current);
            turn.sent_ms = now;
        }
        out.push(notice);
    }

    fn glance_now(&self) -> GlanceKey {
        let mut waiting = 0u32;
        let mut running = 0u32;
        let mut threads: Vec<(u8, u64, u64, LivePhase)> = Vec::new();
        for t in self.state.threads.values().filter(|t| !t.archived) {
            let needs = !t.pending.is_empty() || t.status == ThreadStatus::Waiting;
            waiting += t.pending.len() as u32;
            if t.status.is_busy() {
                running += 1;
            }
            if needs {
                threads.push((0, u64::MAX - t.updated_ms, t.id.0, LivePhase::NeedsYou));
            } else if t.status.is_busy() {
                threads.push((1, u64::MAX - t.updated_ms, t.id.0, LivePhase::Working));
            }
        }
        threads.sort_by_key(|t| (t.0, t.1, t.2));
        threads.truncate(payload::GLANCE_THREADS);
        let limits = self
            .state
            .quota
            .accounts
            .iter()
            .filter_map(|a| {
                let w = a.tightest()?;
                let percent = (w.used() * 10.0).round().clamp(0.0, 10.0) as u8 * 10;
                Some((format!("{} · {}", a.name, w.label), percent))
            })
            .take(3)
            .collect();
        (waiting, running, threads.into_iter().map(|(_, _, id, phase)| (id, phase)).collect(), limits)
    }

    fn glance(&mut self, now: u64, out: &mut Vec<Notice>) {
        let current = self.glance_now();
        if self.glance_sent.as_ref() == Some(&current) {
            return;
        }
        let more_waiting = self.glance_sent.as_ref().is_none_or(|g| current.0 > g.0);
        if !more_waiting && now.saturating_sub(self.glance_ms) < GLANCE_EVERY_MS {
            return;
        }
        let threads = current
            .2
            .iter()
            .map(|(id, phase)| GlanceThread {
                thread: *id,
                title: self.state.threads.get(&ThreadId(*id)).map(title_of).map(|t| payload::clip(&t, 40)).unwrap_or_default(),
                phase: *phase,
            })
            .collect();
        out.push(Notice::Glance(Glance {
            host: self.host.clone(),
            waiting: current.0,
            running: current.1,
            threads,
            limits: current
                .3
                .iter()
                .map(|(label, used_percent)| GlanceLimit {
                    label: label.clone(),
                    used_percent: *used_percent,
                    resets_ms: self
                        .state
                        .quota
                        .accounts
                        .iter()
                        .find(|a| label.starts_with(&a.name))
                        .and_then(|a| a.tightest())
                        .map(|w| w.window.resets_ms)
                        .filter(|r| *r > 0),
                })
                .collect(),
            at_ms: now,
        }));
        self.glance_sent = Some(current);
        self.glance_ms = now;
    }
}

/// The alert for a new request, with the buttons that answer it.
pub fn request_alert(host: &str, thread: &Thread, request: &AgentRequest, now: u64) -> Alert {
    let action = |id: &str, label: &str, destructive: bool| AlertAction { id: id.into(), label: label.into(), destructive };
    let approve = || vec![action("allow", "Allow", false), action("deny", "Deny", true)];
    let (kind, body, actions) = match &request.kind {
        RequestKind::Command { command, .. } => (AlertKind::Approval, format!("Run {command}"), approve()),
        RequestKind::FileChange { path, .. } => (AlertKind::Approval, format!("Change {path}"), approve()),
        RequestKind::Tool { name, .. } => (AlertKind::Approval, format!("Use {name}"), approve()),
        RequestKind::Plan { plan } => (
            AlertKind::Approval,
            format!("Plan ready: {}", first_paragraph(plan)),
            vec![action("allow", "Start", false), action("deny", "Keep planning", true)],
        ),
        RequestKind::Question { question, options, multi_select, .. } if !options.is_empty() && !*multi_select => (
            AlertKind::Question,
            question.clone(),
            options.iter().enumerate().map(|(i, o)| action(&format!("option:{i}"), &o.label, false)).collect(),
        ),
        RequestKind::Question { question, .. } => (AlertKind::Input, question.clone(), Vec::new()),
        // Never answered from a notification: a secret is typed in the app,
        // and linking a machine is chosen there.
        RequestKind::Secret { name, .. } => (AlertKind::Input, format!("Needs the secret {name}"), Vec::new()),
        RequestKind::Link { machine, .. } if !machine.is_empty() => {
            (AlertKind::Input, format!("Wants to link {machine}"), Vec::new())
        }
        RequestKind::Link { .. } => (AlertKind::Input, "Wants to link another machine".to_owned(), Vec::new()),
    };
    Alert { kind, host: host.to_owned(), thread: thread.id.0, title: title_of(thread), body, request: Some(request.id.0), actions, at_ms: now }
        .clipped()
}

fn title_of(thread: &Thread) -> String {
    if thread.title.trim().is_empty() { "New thread".to_owned() } else { thread.title.clone() }
}

/// The answer's first paragraph, without Markdown's heaviest marks.
fn first_paragraph(text: &str) -> String {
    let para = text.trim().split("\n\n").next().unwrap_or_default();
    let plain: String = para.chars().filter(|c| !matches!(c, '*' | '`' | '#')).collect();
    payload::clip(&plain.split_whitespace().collect::<Vec<_>>().join(" "), payload::BODY_MAX)
}

/// "Editing src/main.rs", from a running tool call.
fn doing(tool: &ToolCall) -> String {
    let title: String = tool.title.chars().take(60).collect();
    match tool.kind {
        ToolKind::Command => format!("Running {title}"),
        ToolKind::Edit => format!("Editing {title}"),
        ToolKind::Read => format!("Reading {title}"),
        ToolKind::Search => format!("Searching {title}"),
        ToolKind::Web => format!("Browsing {title}"),
        ToolKind::Task => format!("Delegating {title}"),
        ToolKind::Todo => "Planning".to_owned(),
        ToolKind::Mcp | ToolKind::Other => title,
    }
    .trim()
    .to_owned()
}

#[cfg(feature = "engine")]
pub use serve::Push;

#[cfg(feature = "engine")]
mod serve {
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use orbit_core::EngineHandle;
    use orbit_core::forge::http;
    use orbit_relay::api::{Ack, BoxKind, BoxSpec, Inbox, PushResult};
    use orbit_relay::payload::Answer;
    use orbit_relay::seal::{random_id, unb64};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    use super::*;
    use crate::Backend;

    /// Answers remembered, so a replayed one is not acted on twice.
    const NONCES: usize = 1024;

    enum Ctl {
        /// Settings or registrations changed: open mailboxes, restart the
        /// inbox poll.
        Changed,
        /// The automations' webhooks changed (their tokens): open and close
        /// their drop boxes, restart the webhook inbox poll.
        Hooks(Vec<String>),
        Test,
        Answer { device: String, answer: Answer },
    }

    /// The host's push publisher.
    pub struct Push {
        data_dir: PathBuf,
        host: String,
        inner: Mutex<Inner>,
        ctl: UnboundedSender<Ctl>,
    }

    struct Inner {
        file: PushFile,
        error: Option<String>,
        nonces: VecDeque<String>,
        /// (device, thread) whose Live Activity was started by push.
        started: HashSet<(String, u64)>,
        /// The last answers acted on (request, result), newest last.
        answered: VecDeque<(RequestId, Result<(), String>)>,
        /// The automations' webhook tokens, and the drop boxes open for
        /// them on the relay (box → token).
        hooks: Vec<String>,
        hook_boxes: HashMap<String, String>,
        /// Held deliveries handed to automations (tests, diagnostics).
        held_delivered: u64,
    }

    impl Push {
        /// Reads `push.json` and starts the publisher on its own thread.
        pub fn start(engine: EngineHandle, data_dir: &Path) -> Arc<Self> {
            let (ctl, rx) = unbounded_channel();
            let push = Arc::new(Self {
                data_dir: data_dir.to_owned(),
                host: crate::share::device_name(),
                inner: Mutex::new(Inner {
                    file: PushFile::load(data_dir),
                    error: None,
                    nonces: VecDeque::new(),
                    started: HashSet::new(),
                    answered: VecDeque::new(),
                    hooks: Vec::new(),
                    hook_boxes: HashMap::new(),
                    held_delivered: 0,
                }),
                ctl,
            });
            let runner = push.clone();
            let spawned = std::thread::Builder::new().name("orbit-push".into()).stack_size(1024 * 1024).spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                runtime.block_on(run(runner, engine, rx));
            });
            if let Err(err) = spawned {
                push.lock().error = Some(err.to_string());
            }
            let _ = push.ctl.send(Ctl::Changed);
            push
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
            self.inner.lock().unwrap_or_else(|e| e.into_inner())
        }

        fn save(&self, inner: &Inner) {
            if let Err(err) = inner.file.save(&self.data_dir) {
                log::warn!("couldn’t save {FILE}: {err}");
            }
        }

        pub fn status(&self, asking: Option<&str>) -> PushStatus {
            let inner = self.lock();
            inner.file.status(inner.error.clone(), asking)
        }

        /// The answers acted on lately (tests, diagnostics).
        pub fn answered(&self) -> Vec<(RequestId, Result<(), String>)> {
            self.lock().answered.iter().cloned().collect()
        }

        /// How many deliveries the relay held were handed to automations
        /// (tests, diagnostics).
        pub fn held_delivered(&self) -> u64 {
            self.lock().held_delivered
        }

        /// The relay's address and token when webhooks can be held there.
        fn relay(&self) -> Option<(String, String)> {
            let inner = self.lock();
            (!inner.file.relay_url.is_empty() && !inner.file.relay_token.is_empty())
                .then(|| (inner.file.relay_url.clone(), inner.file.relay_token.clone()))
        }

        /// Opens a webhook drop box for every hook that has none, and
        /// closes the boxes of hooks that are gone. Returns whether any box
        /// is open.
        async fn sync_webhook_boxes(&self) -> bool {
            let Some((relay, token)) = self.relay() else {
                self.lock().hook_boxes.clear();
                return false;
            };
            let (wanted, open): (HashMap<String, String>, HashMap<String, String>) = {
                let inner = self.lock();
                (inner.hooks.iter().map(|t| (webhook_box(t), t.clone())).collect(), inner.hook_boxes.clone())
            };
            let auth = format!("Bearer {token}");
            for id in open.keys().filter(|id| !wanted.contains_key(*id)) {
                let url = format!("{relay}/v1/boxes/{id}");
                let _ = http::send("DELETE", &url, &[("authorization", auth.clone())], None).await;
                self.lock().hook_boxes.remove(id);
            }
            for (id, hook) in wanted.iter().filter(|(id, _)| !open.contains_key(*id)) {
                let spec = serde_json::to_vec(&BoxSpec { kind: BoxKind::Webhook, label: "automation webhook".into() }).unwrap_or_default();
                let headers = [("authorization", auth.clone()), ("content-type", "application/json".to_owned())];
                match http::send("PUT", &format!("{relay}/v1/boxes/{id}"), &headers, Some(spec)).await {
                    Ok(r) if r.status == 204 => {
                        self.lock().hook_boxes.insert(id.clone(), hook.clone());
                    }
                    Ok(r) => self.lock().error = Some(relay_error(r.status, &r.body)),
                    Err(err) => self.lock().error = Some(err.to_string()),
                }
            }
            !self.lock().hook_boxes.is_empty()
        }

        /// A command from the computer itself (`device` is `None`) or from a
        /// paired device (its id and name).
        pub fn command(&self, device: Option<(&str, &str)>, command: PushCommand) -> Result<PushStatus, String> {
            let at_computer = || if device.is_some() { Err("That is managed on the computer itself.".to_owned()) } else { Ok(()) };
            let from_device = || device.ok_or_else(|| "Only a paired device registers itself for push.".to_owned());
            match command {
                PushCommand::Status => {}
                PushCommand::Configure(config) => {
                    at_computer()?;
                    let url = config.relay_url.trim().trim_end_matches('/').to_owned();
                    let loopback = url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost");
                    if !url.is_empty() && !url.starts_with("https://") && !loopback {
                        return Err("Use the relay’s https:// address.".into());
                    }
                    let mut inner = self.lock();
                    inner.file.enabled = config.enabled;
                    if inner.file.relay_url != url {
                        // Mailboxes live on the old relay.
                        for d in &mut inner.file.devices {
                            d.mailbox.clear();
                        }
                    }
                    inner.file.relay_url = url;
                    if !config.relay_token.trim().is_empty() {
                        inner.file.relay_token = config.relay_token.trim().to_owned();
                    }
                    inner.error = None;
                    self.save(&inner);
                }
                PushCommand::Register(registration) => {
                    let (id, name) = from_device()?;
                    let to = target_of(&registration.service)?;
                    PushKey::from_base64(&registration.key).map_err(|_| "The push key must be 32 bytes of base64.".to_owned())?;
                    let mut inner = self.lock();
                    let mailbox = inner.file.devices.iter().find(|d| d.device == id).map(|d| d.mailbox.clone()).unwrap_or_default();
                    let mailbox = if mailbox.is_empty() { random_id(24).map_err(|e| e.to_string())? } else { mailbox };
                    let live_tokens = inner.file.devices.iter().find(|d| d.device == id).map(|d| d.live_tokens.clone()).unwrap_or_default();
                    inner.file.devices.retain(|d| d.device != id);
                    inner.file.devices.push(PushTarget {
                        device: id.to_owned(),
                        name: name.to_owned(),
                        to,
                        key: registration.key,
                        alerts: registration.alerts,
                        live: registration.live,
                        live_start_token: registration.live_start_token,
                        live_tokens,
                        glance: registration.glance,
                        mailbox,
                        registered_ms: now_ms(),
                        last_push_ms: 0,
                        error: String::new(),
                    });
                    self.save(&inner);
                }
                PushCommand::Unregister => {
                    let (id, _) = from_device()?;
                    self.forget(id);
                }
                PushCommand::LiveActivity { thread, token } => {
                    let (id, _) = from_device()?;
                    let mut inner = self.lock();
                    let device = inner.file.devices.iter_mut().find(|d| d.device == id).ok_or("This device isn’t registered for push.")?;
                    if token.is_empty() {
                        device.live_tokens.remove(&thread.0);
                    } else {
                        device.live_tokens.insert(thread.0, token);
                    }
                    self.save(&inner);
                }
                PushCommand::Test => {
                    at_computer()?;
                    let inner = self.lock();
                    if !inner.file.enabled {
                        return Err("Turn on “Publish agent activity” first.".into());
                    }
                    if inner.file.devices.is_empty() {
                        return Err("No device has registered for notifications yet.".into());
                    }
                    drop(inner);
                    let _ = self.ctl.send(Ctl::Test);
                }
                PushCommand::Forget { device } => {
                    at_computer()?;
                    self.forget(&device);
                }
            }
            let _ = self.ctl.send(Ctl::Changed);
            Ok(self.status(device.map(|(id, _)| id)))
        }

        /// Stops pushing to a device (unregistered or revoked).
        pub fn forget(&self, device: &str) {
            let mut inner = self.lock();
            let before = inner.file.devices.len();
            let gone: Vec<String> = inner.file.devices.iter().filter(|d| d.device == device).map(|d| d.mailbox.clone()).collect();
            inner.file.devices.retain(|d| d.device != device);
            if inner.file.devices.len() != before {
                self.save(&inner);
                let (relay, token) = (inner.file.relay_url.clone(), inner.file.relay_token.clone());
                drop(inner);
                if !relay.is_empty() {
                    for mailbox in gone.into_iter().filter(|m| !m.is_empty()) {
                        let (relay, token) = (relay.clone(), token.clone());
                        // Best effort, on whatever runtime is current.
                        if let Ok(handle) = tokio::runtime::Handle::try_current() {
                            handle.spawn(async move {
                                let url = format!("{relay}/v1/boxes/{mailbox}");
                                let _ = http::send("DELETE", &url, &[("authorization", format!("Bearer {token}"))], None).await;
                            });
                        }
                    }
                }
            }
        }

        /// Seals and sends notices to every device that wants them.
        fn deliver(self: &Arc<Self>, notices: Vec<Notice>) {
            if notices.is_empty() {
                return;
            }
            let mut inner = self.lock();
            if !inner.file.enabled {
                return;
            }
            let (relay, token) = (inner.file.relay_url.clone(), inner.file.relay_token.clone());
            let mut jobs = Vec::new();
            let mut ended = Vec::new();
            for notice in &notices {
                for target in &inner.file.devices {
                    let thread = match notice {
                        Notice::Live(l) => Some(l.thread),
                        _ => None,
                    };
                    let key = thread.map(|t| (target.device.clone(), t));
                    let started = key.as_ref().is_some_and(|k| inner.started.contains(k));
                    if let Some(request) = plan(target, notice, started) {
                        if request.kind == PushKind::LiveStart
                            && let Some(k) = key.clone()
                        {
                            jobs.push((target.device.clone(), request, Some(k)));
                        } else {
                            jobs.push((target.device.clone(), request, None));
                        }
                    }
                    if let (Notice::Live(l), Some(k)) = (notice, key)
                        && l.phase.is_end()
                    {
                        ended.push(k);
                    }
                }
            }
            for k in &ended {
                inner.started.remove(k);
            }
            for (_, _, started) in &jobs {
                if let Some(k) = started {
                    inner.started.insert(k.clone());
                }
            }
            drop(inner);
            for (device, request, _) in jobs {
                let push = self.clone();
                let (relay, token) = (relay.clone(), token.clone());
                tokio::spawn(async move {
                    let result = send(&relay, &token, &request).await;
                    push.record(&device, result);
                });
            }
        }

        fn record(&self, device: &str, result: Result<PushResult, String>) {
            let mut inner = self.lock();
            let result = result.unwrap_or_else(|error| PushResult { ok: false, gone: false, error });
            if result.gone {
                log::info!("push: {device}’s registration is gone; forgetting it");
                inner.file.devices.retain(|d| d.device != device);
            } else if let Some(d) = inner.file.devices.iter_mut().find(|d| d.device == device) {
                d.error = result.error.clone();
                if result.ok {
                    d.last_push_ms = now_ms();
                }
            }
            inner.error = (!result.ok && !result.error.is_empty()).then(|| result.error.clone());
            self.save(&inner);
        }

        fn remember(&self, nonce: &str) -> bool {
            let mut inner = self.lock();
            if inner.nonces.iter().any(|n| n == nonce) {
                return false;
            }
            inner.nonces.push_back(nonce.to_owned());
            while inner.nonces.len() > NONCES {
                inner.nonces.pop_front();
            }
            true
        }

        fn note_answer(&self, request: RequestId, result: Result<(), String>) {
            let mut inner = self.lock();
            inner.answered.push_back((request, result));
            while inner.answered.len() > 32 {
                inner.answered.pop_front();
            }
        }

        /// Opens the relay drop boxes the devices answer into.
        async fn open_mailboxes(&self) {
            let (relay, token, boxes) = {
                let inner = self.lock();
                if !inner.file.enabled || inner.file.relay_url.is_empty() || inner.file.relay_token.is_empty() {
                    return;
                }
                let boxes: Vec<(String, String)> = inner.file.devices.iter().map(|d| (d.device.clone(), d.mailbox.clone())).collect();
                (inner.file.relay_url.clone(), inner.file.relay_token.clone(), boxes)
            };
            for (device, mut mailbox) in boxes {
                if mailbox.is_empty() {
                    let Ok(fresh) = random_id(24) else { continue };
                    mailbox = fresh;
                    let mut inner = self.lock();
                    if let Some(d) = inner.file.devices.iter_mut().find(|d| d.device == device) {
                        d.mailbox = mailbox.clone();
                    }
                    self.save(&inner);
                }
                let spec = serde_json::to_vec(&BoxSpec { kind: BoxKind::Device, label: device.clone() }).unwrap_or_default();
                let url = format!("{relay}/v1/boxes/{mailbox}");
                let headers = [("authorization", format!("Bearer {token}")), ("content-type", "application/json".to_owned())];
                match http::send("PUT", &url, &headers, Some(spec)).await {
                    Ok(r) if r.status == 204 => {}
                    Ok(r) => self.lock().error = Some(relay_error(r.status, &r.body)),
                    Err(err) => self.lock().error = Some(err.to_string()),
                }
            }
        }
    }

    fn relay_error(status: u16, body: &[u8]) -> String {
        let text = String::from_utf8_lossy(body);
        match status {
            401 => "The relay doesn’t know this host’s token.".to_owned(),
            _ => format!("The relay answered {status}: {}", text.trim()),
        }
    }

    /// One push: through the relay, or straight to a UnifiedPush endpoint
    /// when there is none.
    async fn send(relay: &str, token: &str, request: &PushRequest) -> Result<PushResult, String> {
        if relay.is_empty() {
            let Target::UnifiedPush { endpoint } = &request.to else {
                return Err("APNs and FCM need a push relay (Settings › Hosts).".into());
            };
            let bytes = unb64(&request.blob).map_err(|e| e.to_string())?;
            let headers = [
                ("content-type", "application/octet-stream".to_owned()),
                ("ttl", request.ttl_s.unwrap_or(86_400).to_string()),
                ("urgency", if request.urgent { "high" } else { "normal" }.to_owned()),
            ];
            let response = http::send("POST", endpoint, &headers, Some(bytes)).await.map_err(|e| e.to_string())?;
            return Ok(match response.status {
                200..=299 => PushResult { ok: true, ..PushResult::default() },
                404 | 410 => PushResult { ok: false, gone: true, error: "The UnifiedPush endpoint is gone.".into() },
                status => PushResult { ok: false, gone: false, error: format!("The UnifiedPush server answered {status}.") },
            });
        }
        let body = serde_json::to_vec(request).map_err(|e| e.to_string())?;
        let headers = [("authorization", format!("Bearer {token}")), ("content-type", "application/json".to_owned())];
        let response = http::send("POST", &format!("{relay}/v1/push"), &headers, Some(body)).await.map_err(|e| e.to_string())?;
        if response.status != 200 {
            return Err(relay_error(response.status, &response.body));
        }
        serde_json::from_slice(&response.body).map_err(|_| "The relay’s answer wasn’t understood.".to_owned())
    }

    /// Long-polls the relay for the devices' answers while publishing.
    async fn poll_inbox(push: Arc<Push>) {
        let mut backoff = Duration::from_secs(2);
        loop {
            let (relay, token, enabled) = {
                let inner = push.lock();
                (inner.file.relay_url.clone(), inner.file.relay_token.clone(), inner.file.enabled)
            };
            if !enabled || relay.is_empty() || token.is_empty() {
                return;
            }
            let url = format!("{relay}/v1/inbox?kind=device&wait=25");
            let auth = [("authorization", format!("Bearer {token}"))];
            let inbox = match http::send_with("GET", &url, &auth, None, Duration::from_secs(40)).await {
                Ok(r) if r.status == 200 => serde_json::from_slice::<Inbox>(&r.body).map_err(|_| "The relay’s inbox wasn’t understood.".to_owned()),
                Ok(r) => Err(relay_error(r.status, &r.body)),
                Err(err) => Err(err.to_string()),
            };
            let inbox = match inbox {
                Ok(inbox) => {
                    backoff = Duration::from_secs(2);
                    inbox
                }
                Err(err) => {
                    push.lock().error = Some(err);
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                    continue;
                }
            };
            let mut ids = Vec::new();
            for item in inbox.items {
                ids.push(item.id);
                let found = {
                    let inner = push.lock();
                    inner.file.devices.iter().find(|d| d.mailbox == item.box_id).map(|d| (d.device.clone(), d.key.clone()))
                };
                let Some((device, key)) = found else { continue };
                let Ok(key) = PushKey::from_base64(&key) else { continue };
                let Some(text) = unb64(&item.body).ok().and_then(|b| String::from_utf8(b).ok()) else { continue };
                match Answer::open(&key, &device, text.trim(), now_ms()) {
                    Ok(answer) if push.remember(&answer.nonce) => {
                        let _ = push.ctl.send(Ctl::Answer { device, answer });
                    }
                    Ok(_) => log::info!("push: ignored a replayed answer from {device}"),
                    Err(err) => log::info!("push: refused an answer for {device}: {err}"),
                }
            }
            if !ids.is_empty() {
                let body = serde_json::to_vec(&Ack { ids }).unwrap_or_default();
                let headers = [("authorization", format!("Bearer {token}")), ("content-type", "application/json".to_owned())];
                let _ = http::send("POST", &format!("{relay}/v1/inbox/ack"), &headers, Some(body)).await;
            }
        }
    }

    /// Long-polls the relay for webhook deliveries it held and hands each
    /// to its automation, as the webhook listener would.
    async fn poll_webhooks(push: Arc<Push>, engine: EngineHandle) {
        let mut backoff = Duration::from_secs(2);
        loop {
            let Some((relay, token)) = push.relay() else { return };
            if push.lock().hook_boxes.is_empty() {
                return;
            }
            let url = format!("{relay}/v1/inbox?kind=webhook&wait=25");
            let auth = [("authorization", format!("Bearer {token}"))];
            let inbox = match http::send_with("GET", &url, &auth, None, Duration::from_secs(40)).await {
                Ok(r) if r.status == 200 => serde_json::from_slice::<Inbox>(&r.body).map_err(|_| "The relay’s inbox wasn’t understood.".to_owned()),
                Ok(r) => Err(relay_error(r.status, &r.body)),
                Err(err) => Err(err.to_string()),
            };
            let inbox = match inbox {
                Ok(inbox) => {
                    backoff = Duration::from_secs(2);
                    inbox
                }
                Err(err) => {
                    push.lock().error = Some(err);
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                    continue;
                }
            };
            let mut ids = Vec::new();
            for item in inbox.items {
                let hook = push.lock().hook_boxes.get(&item.box_id).cloned();
                let request = hook.as_deref().and_then(|hook| held_request(hook, &item).map(|r| (hook.to_owned(), r)));
                let Some((hook, request)) = request else {
                    // A box no hook owns any more, or a body that isn't base64.
                    ids.push(item.id);
                    continue;
                };
                let command = Command::Automation(AutomationCommand::Deliver { token: hook, request: Box::new(request) });
                match engine.call(command).await {
                    Ok(result) => {
                        if let Err(err) = result {
                            log::info!("push: a held webhook delivery was refused: {err}");
                        }
                        push.lock().held_delivered += 1;
                        ids.push(item.id);
                    }
                    // The engine stopped: leave the rest held for next time.
                    Err(_) => break,
                }
            }
            if !ids.is_empty() {
                let body = serde_json::to_vec(&Ack { ids }).unwrap_or_default();
                let headers = [("authorization", format!("Bearer {token}")), ("content-type", "application/json".to_owned())];
                let _ = http::send("POST", &format!("{relay}/v1/inbox/ack"), &headers, Some(body)).await;
            }
        }
    }

    async fn run(push: Arc<Push>, engine: EngineHandle, mut ctl: UnboundedReceiver<Ctl>) {
        let mut watcher = Watcher::new(push.host.clone());
        let mut feed = Backend::Local(engine.clone()).feed();
        let mut poller: Option<tokio::task::JoinHandle<()>> = None;
        let mut hook_poller: Option<tokio::task::JoinHandle<()>> = None;
        let mut due: Option<tokio::time::Instant> = None;
        loop {
            due = match (watcher.busy(), due) {
                (false, _) => None,
                (true, Some(at)) => Some(at),
                (true, None) => Some(tokio::time::Instant::now() + Duration::from_secs(2)),
            };
            tokio::select! {
                batch = feed.next_batch() => match batch {
                    Some(updates) => {
                        let notices = watcher.apply(updates, now_ms());
                        push.deliver(notices);
                        let hooks = webhook_tokens(&watcher.state.automations);
                        if hooks != push.lock().hooks {
                            let _ = push.ctl.send(Ctl::Hooks(hooks));
                        }
                    }
                    None => break,
                },
                _ = sleep_until(due) => {
                    due = None;
                    let notices = watcher.tick(now_ms());
                    push.deliver(notices);
                }
                message = ctl.recv() => match message {
                    Some(Ctl::Hooks(hooks)) => {
                        push.lock().hooks = hooks;
                        restart_hooks(&push, &engine, &mut hook_poller).await;
                    }
                    Some(Ctl::Changed) => {
                        restart_hooks(&push, &engine, &mut hook_poller).await;
                        push.open_mailboxes().await;
                        let wanted = {
                            let inner = push.lock();
                            inner.file.enabled && !inner.file.relay_url.is_empty() && !inner.file.relay_token.is_empty() && !inner.file.devices.is_empty()
                        };
                        if let Some(p) = poller.take() {
                            p.abort();
                        }
                        if wanted {
                            poller = Some(tokio::spawn(poll_inbox(push.clone())));
                        }
                    }
                    Some(Ctl::Test) => {
                        let alert = Alert {
                            kind: AlertKind::Finished,
                            host: push.host.clone(),
                            thread: 0,
                            title: "Test".into(),
                            body: format!("Notifications from {} work.", push.host),
                            request: None,
                            actions: Vec::new(),
                            at_ms: now_ms(),
                        };
                        push.deliver(vec![Notice::Alert(alert)]);
                    }
                    Some(Ctl::Answer { device, answer }) => {
                        let request = watcher
                            .state
                            .threads
                            .get(&ThreadId(answer.thread))
                            .and_then(|t| t.pending.iter().find(|p| p.request.id == RequestId(answer.request)))
                            .map(|p| p.request.clone());
                        let name = push.lock().file.devices.iter().find(|d| d.device == device).map(|d| d.name.clone()).unwrap_or(device);
                        let request_id = RequestId(answer.request);
                        let decision = request
                            .ok_or_else(|| "That request was already answered.".to_owned())
                            .and_then(|r| decision_for(&r, &answer.reply));
                        match decision {
                            Ok(decision) => {
                                let via = Via { channel: "Notification".into(), user: name };
                                let action = ViaAction::Resolve { thread: ThreadId(answer.thread), request: request_id, decision };
                                let reply = engine.call(Command::Via { via, action });
                                let push = push.clone();
                                tokio::spawn(async move {
                                    let result = match reply.await {
                                        Ok(Ok(_)) => Ok(()),
                                        Ok(Err(err)) => Err(err),
                                        Err(_) => Err("The engine stopped.".to_owned()),
                                    };
                                    push.note_answer(request_id, result);
                                });
                            }
                            Err(err) => push.note_answer(request_id, Err(err)),
                        }
                    }
                    None => break,
                },
            }
        }
        if let Some(p) = poller {
            p.abort();
        }
        if let Some(p) = hook_poller {
            p.abort();
        }
    }

    /// Opens and closes webhook boxes to match the hooks, and (re)starts
    /// the webhook inbox poll while any is open.
    async fn restart_hooks(push: &Arc<Push>, engine: &EngineHandle, poller: &mut Option<tokio::task::JoinHandle<()>>) {
        if let Some(p) = poller.take() {
            p.abort();
        }
        if push.sync_webhook_boxes().await {
            *poller = Some(tokio::spawn(poll_webhooks(push.clone(), engine.clone())));
        }
    }

    async fn sleep_until(at: Option<tokio::time::Instant>) {
        match at {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests;
