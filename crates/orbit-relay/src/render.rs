//! What the device shows for a notice, and what pressing a button sends.
//!
//! Decided here, in Rust, for every place the operating system runs code of
//! its own: the iOS Notification Service Extension, the Live Activity and
//! widget views, Android's push receiver and app widget. Those are thin
//! shims (`apps/mobile/native/`, through `orbit-push-shim`'s C and JNI
//! functions) that read the key from the keychain or keystore, call
//! [`show`] or [`respond`], and hand the result to the system.

use serde::{Deserialize, Serialize};

use crate::payload::{Alert, AlertKind, Answer, AnswerReply, Glance, LivePhase, LiveState, Notice};
use crate::seal::SealError;

/// A button on a shown notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub destructive: bool,
    /// The system asks for Face ID, the fingerprint or the passcode before
    /// the answer is sent (every button that answers the agent).
    #[serde(default)]
    pub authenticate: bool,
    /// Opens a text field (a reply to "waiting for you").
    #[serde(default)]
    pub text_input: bool,
}

/// A running turn, as a Live Activity or an ongoing notification shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveView {
    pub title: String,
    /// "Editing src/main.rs", "Needs you", "Finished".
    pub status: String,
    pub phase: LivePhase,
    /// The timer counts from here on the device.
    pub started_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
    /// "2 queued", empty when none.
    pub queued: String,
}

/// Everything a shim needs to show a notice.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    /// `alert`, `live` or `glance`.
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub body: String,
    /// The notification category (its buttons), `orbit.approval` …
    pub category: String,
    /// Notifications of one thread group together.
    pub group: String,
    pub actions: Vec<ShownAction>,
    /// Time-sensitive (iOS) / high importance (Android).
    pub urgent: bool,
    pub thread: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<u64>,
    /// Opens the thread in the app.
    pub open_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glance: Option<Glance>,
}

/// The link that opens a thread (`orbit://thread?host=…&id=…`).
pub fn thread_url(host: &str, thread: u64) -> String {
    let host: String = host
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    format!("orbit://thread?host={host}&id={thread:x}")
}

/// What to show for `notice` from the host the device calls `host`.
pub fn show(notice: &Notice, host: &str) -> Shown {
    match notice {
        Notice::Alert(alert) => show_alert(alert, host),
        Notice::Live(live) => show_live(live, host),
        Notice::Glance(glance) => {
            let body = match (glance.waiting, glance.running) {
                (0, 0) => "Nothing running".to_owned(),
                (0, r) => format!("{r} working"),
                (w, 0) => format!("{w} waiting for you"),
                (w, r) => format!("{w} waiting for you · {r} working"),
            };
            Shown {
                kind: "glance".into(),
                title: host.to_owned(),
                subtitle: String::new(),
                body,
                category: String::new(),
                group: format!("{host}:glance"),
                actions: Vec::new(),
                urgent: false,
                thread: 0,
                request: None,
                open_url: "orbit://inbox".into(),
                live: None,
                glance: Some(glance.clone()),
            }
        }
    }
}

fn show_alert(alert: &Alert, host: &str) -> Shown {
    let mut actions: Vec<ShownAction> = alert
        .actions
        .iter()
        .map(|a| ShownAction { id: a.id.clone(), label: a.label.clone(), destructive: a.destructive, authenticate: true, text_input: false })
        .collect();
    if alert.kind == AlertKind::Input && alert.request.is_some() {
        actions.push(ShownAction { id: "reply".into(), label: "Reply".into(), destructive: false, authenticate: true, text_input: true });
    }
    let thread = alert.thread;
    Shown {
        kind: "alert".into(),
        title: alert.headline(),
        subtitle: if host.is_empty() { alert.host.clone() } else { host.to_owned() },
        body: alert.body.clone(),
        category: alert.kind.category().to_owned(),
        group: alert.group(),
        actions,
        urgent: alert.kind.urgent(),
        thread,
        request: alert.request,
        open_url: thread_url(if host.is_empty() { &alert.host } else { host }, thread),
        live: None,
        glance: None,
    }
}

fn show_live(live: &LiveState, host: &str) -> Shown {
    let status = match live.phase {
        LivePhase::Working if live.step.is_empty() => "Working".to_owned(),
        LivePhase::Working => live.step.clone(),
        LivePhase::NeedsYou => "Needs you".to_owned(),
        LivePhase::Finished => "Finished".to_owned(),
        LivePhase::Failed => "Failed".to_owned(),
        LivePhase::Stopped => "Stopped".to_owned(),
    };
    let queued = match live.queued {
        0 => String::new(),
        n => format!("{n} queued"),
    };
    Shown {
        kind: "live".into(),
        title: live.title.clone(),
        subtitle: host.to_owned(),
        body: status.clone(),
        category: String::new(),
        group: format!("{host}:{}", live.thread),
        actions: Vec::new(),
        urgent: live.phase == LivePhase::NeedsYou,
        thread: live.thread,
        request: None,
        open_url: thread_url(host, live.thread),
        live: Some(LiveView { title: live.title.clone(), status, phase: live.phase, started_ms: live.started_ms, ended_ms: live.ended_ms, queued }),
        glance: None,
    }
}

/// The answer for pressing `action` (with `text` for a reply) on the
/// notification of request `request` in `thread`. `None` for a button that
/// answers nothing (it only opens the app).
pub fn respond(thread: u64, request: u64, action: &str, text: Option<&str>, now_ms: u64) -> Result<Option<Answer>, SealError> {
    let reply = match action {
        "allow" => AnswerReply::Allow,
        "allow_always" => AnswerReply::AllowAlways,
        "deny" => AnswerReply::Deny,
        "reply" => match text.map(str::trim).filter(|t| !t.is_empty()) {
            Some(text) => AnswerReply::Text { text: text.to_owned() },
            None => return Ok(None),
        },
        other => match other.strip_prefix("option:").and_then(|n| n.parse().ok()) {
            Some(index) => AnswerReply::Option { index },
            None => return Ok(None),
        },
    };
    Answer::new(thread, request, reply, now_ms).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payload::AlertAction;

    fn alert(kind: AlertKind) -> Alert {
        Alert {
            kind,
            host: "studio".into(),
            thread: 0x2a,
            title: "Fix login".into(),
            body: "Run cargo test".into(),
            request: Some(7),
            actions: vec![AlertAction { id: "allow".into(), label: "Allow".into(), destructive: false }],
            at_ms: 1,
        }
    }

    #[test]
    fn alerts_show_their_buttons_behind_authentication() {
        let shown = show(&Notice::Alert(alert(AlertKind::Approval)), "Studio Mac");
        assert_eq!(shown.title, "Needs approval · Fix login");
        assert_eq!(shown.subtitle, "Studio Mac");
        assert_eq!(shown.category, "orbit.approval");
        assert!(shown.urgent);
        assert!(shown.actions.iter().all(|a| a.authenticate));
        assert_eq!(shown.open_url, "orbit://thread?host=Studio%20Mac&id=2a");
        let input = show(&Notice::Alert(Alert { actions: vec![], ..alert(AlertKind::Input) }), "");
        assert_eq!(input.subtitle, "studio");
        assert_eq!(input.actions.len(), 1);
        assert!(input.actions[0].text_input);
    }

    #[test]
    fn live_and_glance_views() {
        let live = LiveState { thread: 3, title: "Refactor".into(), phase: LivePhase::Working, started_ms: 5, step: String::new(), queued: 2, ended_ms: None };
        let shown = show(&Notice::Live(live.clone()), "h");
        let view = shown.live.unwrap();
        assert_eq!((view.status.as_str(), view.queued.as_str()), ("Working", "2 queued"));
        let needs = show(&Notice::Live(LiveState { phase: LivePhase::NeedsYou, ..live }), "h");
        assert!(needs.urgent);
        let glance = show(&Notice::Glance(Glance { host: "h".into(), waiting: 2, running: 1, ..Glance::default() }), "h");
        assert_eq!(glance.body, "2 waiting for you · 1 working");
    }

    #[test]
    fn buttons_become_answers() {
        assert_eq!(respond(1, 2, "allow", None, 9).unwrap().unwrap().reply, AnswerReply::Allow);
        assert_eq!(respond(1, 2, "option:3", None, 9).unwrap().unwrap().reply, AnswerReply::Option { index: 3 });
        assert_eq!(respond(1, 2, "reply", Some(" yes "), 9).unwrap().unwrap().reply, AnswerReply::Text { text: "yes".into() });
        assert!(respond(1, 2, "reply", Some("  "), 9).unwrap().is_none());
        assert!(respond(1, 2, "open", None, 9).unwrap().is_none());
    }
}
