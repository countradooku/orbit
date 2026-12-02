//! What travels sealed: notices from a host to a device, and answers back.
//!
//! The host builds a [`Notice`] from its engine's events, seals it for each
//! registered device ([`Notice::seal`]) and hands the blob to the relay (or
//! straight to a UnifiedPush endpoint). The device opens it
//! ([`Notice::open`]) in the place the operating system gives it: the
//! Notification Service Extension on iOS, the push service's receiver on
//! Android, the Live Activity's view for a Live Activity state, the widget
//! timeline for a glance.
//!
//! An [`Answer`] is the other way: a notification's action (Approve, Deny,
//! an option, a reply) confirmed with Face ID or the fingerprint, sealed by
//! the device and dropped in its mailbox on the relay when the host can't
//! be reached directly.
//!
//! Plain JSON with short field names: a sealed alert must fit the 4 KB
//! APNs and FCM limits after base64.

use serde::{Deserialize, Serialize};

use crate::seal::{Direction, PushKey, SealError};

/// Longest notification body, in characters.
pub const BODY_MAX: usize = 360;
/// Longest title, in characters.
pub const TITLE_MAX: usize = 80;
/// How long an answer stays valid after the device made it.
pub const ANSWER_TTL_MS: u64 = 10 * 60 * 1000;
/// Options a question's notification offers as actions (iOS shows four at
/// most; the rest are answered in the app).
pub const ACTIONS_MAX: usize = 4;

/// One message for a device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Notice {
    /// A notification to show.
    Alert(Alert),
    /// A running turn's state, for its Live Activity (iOS) or ongoing
    /// notification (Android).
    Live(LiveState),
    /// The counts widgets show (sent silently when they change).
    Glance(Glance),
}

/// What an alert is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    /// A turn finished.
    Finished,
    /// A turn failed.
    Failed,
    /// The agent asks to run something.
    Approval,
    /// The agent asks a question with options.
    Question,
    /// The agent waits for input (a free-form reply).
    Input,
}

impl AlertKind {
    /// The notification category the app registers its actions under.
    pub fn category(self) -> &'static str {
        match self {
            AlertKind::Finished => "orbit.finished",
            AlertKind::Failed => "orbit.failed",
            AlertKind::Approval => "orbit.approval",
            AlertKind::Question => "orbit.question",
            AlertKind::Input => "orbit.input",
        }
    }

    /// Wants the user now (time-sensitive on iOS, high priority on
    /// Android); a finished turn can wait.
    pub fn urgent(self) -> bool {
        matches!(self, AlertKind::Approval | AlertKind::Question | AlertKind::Input | AlertKind::Failed)
    }

    /// The setting a device turns this kind off with.
    pub fn all() -> [AlertKind; 5] {
        [AlertKind::Finished, AlertKind::Failed, AlertKind::Approval, AlertKind::Question, AlertKind::Input]
    }
}

/// A button on the notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertAction {
    /// What the device sends back ([`AnswerReply`] for it is
    /// [`AlertAction::reply`]).
    pub id: String,
    pub label: String,
    /// Shown in red (Deny).
    #[serde(default, skip_serializing_if = "is_false")]
    pub destructive: bool,
}

impl AlertAction {
    /// The answer pressing this button sends.
    pub fn reply(&self) -> Option<AnswerReply> {
        match self.id.as_str() {
            "allow" => Some(AnswerReply::Allow),
            "allow_always" => Some(AnswerReply::AllowAlways),
            "deny" => Some(AnswerReply::Deny),
            id => id.strip_prefix("option:").and_then(|n| n.parse().ok()).map(|index| AnswerReply::Option { index }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub kind: AlertKind,
    /// The host's name (the notification's subtitle when the device has
    /// several hosts).
    pub host: String,
    pub thread: u64,
    /// The thread's title.
    pub title: String,
    pub body: String,
    /// The request the actions answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<AlertAction>,
    pub at_ms: u64,
}

impl Alert {
    /// Clips the title and body to what a notification shows, and the
    /// actions to what it can hold.
    pub fn clipped(mut self) -> Self {
        self.title = clip(&self.title, TITLE_MAX);
        self.body = clip(&self.body, BODY_MAX);
        self.actions.truncate(ACTIONS_MAX);
        self
    }

    /// The notification's title line: what happened, then the thread.
    pub fn headline(&self) -> String {
        let what = match self.kind {
            AlertKind::Finished => "Finished",
            AlertKind::Failed => "Failed",
            AlertKind::Approval => "Needs approval",
            AlertKind::Question => "Has a question",
            AlertKind::Input => "Waiting for you",
        };
        if self.title.is_empty() { what.to_owned() } else { format!("{what} · {}", self.title) }
    }

    /// Notifications of one thread group together.
    pub fn group(&self) -> String {
        format!("{}:{}", self.host, self.thread)
    }
}

/// Where a running turn is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivePhase {
    Working,
    NeedsYou,
    Finished,
    Failed,
    Stopped,
}

impl LivePhase {
    /// The activity ends (and is dismissed a little later).
    pub fn is_end(self) -> bool {
        matches!(self, LivePhase::Finished | LivePhase::Failed | LivePhase::Stopped)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveState {
    pub thread: u64,
    pub title: String,
    pub phase: LivePhase,
    /// When the turn started; the activity counts from here on the device,
    /// so no update is needed every second.
    pub started_ms: u64,
    /// The step it is on ("Editing src/main.rs"), empty between steps.
    #[serde(default)]
    pub step: String,
    /// Messages queued behind the turn.
    #[serde(default)]
    pub queued: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
}

/// One thread on the widget.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlanceThread {
    pub thread: u64,
    pub title: String,
    pub phase: LivePhase,
}

/// A usage limit on the widget.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlanceLimit {
    /// "Claude · 5 hours".
    pub label: String,
    /// 0 to 100.
    pub used_percent: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Glance {
    pub host: String,
    /// Requests waiting for the user.
    pub waiting: u32,
    /// Agents working.
    pub running: u32,
    /// The threads that need the user first, then the running ones; a few.
    #[serde(default)]
    pub threads: Vec<GlanceThread>,
    #[serde(default)]
    pub limits: Vec<GlanceLimit>,
    pub at_ms: u64,
}

/// Threads a glance lists.
pub const GLANCE_THREADS: usize = 4;

impl Notice {
    /// Seals the notice for `device` (its id is bound into the blob).
    pub fn seal(&self, key: &PushKey, device: &str) -> Result<String, SealError> {
        let json = serde_json::to_vec(self).map_err(|_| SealError::Malformed)?;
        key.seal_text(Direction::ToDevice, device.as_bytes(), &json)
    }

    /// Opens a notice sealed for `device`.
    pub fn open(key: &PushKey, device: &str, blob: &str) -> Result<Notice, SealError> {
        let json = key.open_text(Direction::ToDevice, device.as_bytes(), blob)?;
        serde_json::from_slice(&json).map_err(|_| SealError::Malformed)
    }

    /// Replaces an earlier notice with the same id (a Live Activity's
    /// update, a thread's newer alert); at most 64 bytes, as APNs takes.
    pub fn collapse_id(&self) -> String {
        match self {
            Notice::Alert(a) => format!("a{}{}", a.thread, a.request.map(|r| format!(".{r}")).unwrap_or_default()),
            Notice::Live(l) => format!("l{}", l.thread),
            Notice::Glance(_) => "g".into(),
        }
    }
}

/// What the user chose on a notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum AnswerReply {
    Allow,
    AllowAlways,
    Deny,
    /// A question's option, counted from 0.
    Option { index: u32 },
    /// A typed reply (input needed).
    Text { text: String },
}

/// A device's answer to one request, sent through the relay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub thread: u64,
    pub request: u64,
    pub reply: AnswerReply,
    pub at_ms: u64,
    /// Random; the host acts on each answer once.
    pub nonce: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnswerError {
    Seal(SealError),
    /// Older than [`ANSWER_TTL_MS`], or from the future.
    Stale,
}

impl std::fmt::Display for AnswerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnswerError::Seal(e) => e.fmt(f),
            AnswerError::Stale => f.write_str("the answer is too old"),
        }
    }
}

impl Answer {
    pub fn new(thread: u64, request: u64, reply: AnswerReply, at_ms: u64) -> Result<Self, SealError> {
        Ok(Self { thread, request, reply, at_ms, nonce: crate::seal::random_id(12)? })
    }

    /// Seals the answer for the host, from `device`.
    pub fn seal(&self, key: &PushKey, device: &str) -> Result<String, SealError> {
        let json = serde_json::to_vec(self).map_err(|_| SealError::Malformed)?;
        key.seal_text(Direction::ToHost, device.as_bytes(), &json)
    }

    /// Opens an answer from `device` and checks it is recent (`now_ms`).
    pub fn open(key: &PushKey, device: &str, blob: &str, now_ms: u64) -> Result<Answer, AnswerError> {
        let json = key.open_text(Direction::ToHost, device.as_bytes(), blob).map_err(AnswerError::Seal)?;
        let answer: Answer = serde_json::from_slice(&json).map_err(|_| AnswerError::Seal(SealError::Malformed))?;
        // A minute of clock skew either way.
        if answer.at_ms > now_ms + 60_000 || now_ms.saturating_sub(answer.at_ms) > ANSWER_TTL_MS {
            return Err(AnswerError::Stale);
        }
        Ok(answer)
    }
}

/// The first `max` characters, with an ellipsis when cut.
pub fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval() -> Alert {
        Alert {
            kind: AlertKind::Approval,
            host: "studio".into(),
            thread: 7,
            title: "Fix the login bug".into(),
            body: "Run `cargo test -p auth`".into(),
            request: Some(42),
            actions: vec![
                AlertAction { id: "allow".into(), label: "Allow".into(), destructive: false },
                AlertAction { id: "deny".into(), label: "Deny".into(), destructive: true },
            ],
            at_ms: 1_000,
        }
    }

    #[test]
    fn notices_seal_for_one_device() {
        let key = PushKey::generate().unwrap();
        let notice = Notice::Alert(approval());
        let blob = notice.seal(&key, "dev-a").unwrap();
        assert_eq!(Notice::open(&key, "dev-a", &blob).unwrap(), notice);
        assert!(Notice::open(&key, "dev-b", &blob).is_err());
        // The relay sees no text.
        assert!(!blob.contains("login"));
    }

    #[test]
    fn a_long_alert_still_fits_a_push() {
        let key = PushKey::generate().unwrap();
        let mut alert = approval();
        alert.title = "t".repeat(500);
        alert.body = "é".repeat(5_000);
        alert.actions = (0..9).map(|i| AlertAction { id: format!("option:{i}"), label: "x".repeat(40), destructive: false }).collect();
        let alert = alert.clipped();
        assert_eq!(alert.actions.len(), ACTIONS_MAX);
        assert!(alert.body.ends_with('…'));
        let blob = Notice::Alert(alert).seal(&key, "device-id-0123456789").unwrap();
        // Room left for the APNs envelope within its 4096 bytes.
        assert!(blob.len() < 3_000, "{}", blob.len());
    }

    #[test]
    fn actions_map_to_answers() {
        let a = approval();
        assert_eq!(a.actions[0].reply(), Some(AnswerReply::Allow));
        assert_eq!(a.actions[1].reply(), Some(AnswerReply::Deny));
        let option = AlertAction { id: "option:2".into(), label: "Yes".into(), destructive: false };
        assert_eq!(option.reply(), Some(AnswerReply::Option { index: 2 }));
        let odd = AlertAction { id: "open".into(), label: "Open".into(), destructive: false };
        assert_eq!(odd.reply(), None);
        assert_eq!(a.headline(), "Needs approval · Fix the login bug");
        assert_eq!(Notice::Alert(a).collapse_id(), "a7.42");
    }

    #[test]
    fn answers_are_one_way_and_expire() {
        let key = PushKey::generate().unwrap();
        let answer = Answer::new(7, 42, AnswerReply::Allow, 100_000).unwrap();
        let blob = answer.seal(&key, "dev-a").unwrap();
        assert_eq!(Answer::open(&key, "dev-a", &blob, 100_500).unwrap(), answer);
        assert_eq!(Answer::open(&key, "dev-a", &blob, 100_000 + ANSWER_TTL_MS + 1), Err(AnswerError::Stale));
        assert_eq!(Answer::open(&key, "dev-a", &blob, 0), Err(AnswerError::Stale));
        assert!(Answer::open(&key, "dev-b", &blob, 100_500).is_err());
        // A notice can't pass as an answer.
        let notice = Notice::Alert(approval()).seal(&key, "dev-a").unwrap();
        assert!(Answer::open(&key, "dev-a", &notice, 1_000).is_err());
    }

    #[test]
    fn json_is_stable() {
        let live = Notice::Live(LiveState {
            thread: 3,
            title: "Refactor".into(),
            phase: LivePhase::Working,
            started_ms: 10,
            step: "Editing a.rs".into(),
            queued: 2,
            ended_ms: None,
        });
        assert_eq!(
            serde_json::to_string(&live).unwrap(),
            r#"{"t":"live","thread":3,"title":"Refactor","phase":"working","started_ms":10,"step":"Editing a.rs","queued":2}"#
        );
        let glance: Notice = serde_json::from_str(r#"{"t":"glance","host":"h","waiting":1,"running":2,"at_ms":5}"#).unwrap();
        assert_eq!(glance, Notice::Glance(Glance { host: "h".into(), waiting: 1, running: 2, at_ms: 5, ..Default::default() }));
        assert_eq!(clip("  short ", 10), "short");
        assert_eq!(clip("abcdef", 4), "abc…");
    }
}
