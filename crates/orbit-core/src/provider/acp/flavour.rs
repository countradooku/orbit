//! What some ACP agents do differently from the spec, and how the adapter
//! meets them. The flavour is read from the agent's program name, so a
//! user's own instance of the same CLI gets it too.
//!
//! * **Grok** marks the history it replays with `_meta.isReplay` (even
//!   outside `session/load`), sends empty message chunks as keep-alives,
//!   and may report its models and modes only in the `initialize` result's
//!   `_meta` (`modelState`, `modeState`).
//! * **Kiro** steers a running turn with its own `_session/steer` request
//!   (text only: a message with attachments waits for the next turn), then
//!   says when the model read it (`session_info_update` with
//!   `_meta.kiro.kind = "steering_injected"`), after which the model ends
//!   its reply with a `[STEERING steer-…]` note meant for Kiro's own UI that
//!   Orbit drops. Its `allow_always` saves a consent rule for the whole
//!   workspace, which would outlive the thread, so "Allow for session" is
//!   kept by the adapter and answered `allow_once`. Its `autopilot` option
//!   follows the thread's access level (on only with full access).
//! * **fx** reads the user's own MCP servers only when session setup asks
//!   for them (`_meta.fx.profileMcpServers`), names its automatic review
//!   mode `auto` (older releases `code`), asks only about what that review
//!   refused (so in it every request goes to a person), and reports a
//!   cancelled tool as a failure whose text is `Cancelled`.
//! * **Antigravity** has to be signed in before the first session: Orbit
//!   authenticates right after `initialize` instead of waiting for
//!   `session/new` to fail, shows the sign-in link the CLI prints, and
//!   explains its "no browser" error.

use std::path::Path;

use orbit_proto::Access;
use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value, json};

use super::map::{SessionConfig, str_of};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flavour {
    #[default]
    Generic,
    Grok,
    Kiro,
    Fx,
    Antigravity,
}

/// Kiro's steering request.
pub const KIRO_STEER: &str = "_session/steer";
/// Kiro's permission posture option.
pub const KIRO_AUTOPILOT: &str = "autopilot";
/// What the Antigravity CLI prints before its sign-in link.
const ANTIGRAVITY_LINK_PREFIX: &str = "Open the following link to authenticate the ACP server: ";
/// The Antigravity CLI's answer to `authenticate` without a sign-in or a display.
const ANTIGRAVITY_NO_BROWSER: &str = "No browser is available here";

impl Flavour {
    /// The flavour of the agent `binary` runs (a path or a command name).
    pub fn of(binary: Option<&Path>) -> Self {
        let Some(binary) = binary else { return Self::Generic };
        // Both separators, so a Windows path reads the same everywhere.
        let text = binary.to_string_lossy().to_ascii_lowercase();
        let name = text.rsplit(['/', '\\']).next().unwrap_or_default();
        let stem = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".cmd")).unwrap_or(name);
        match stem {
            "grok" => Self::Grok,
            "kiro-cli" | "kiro" => Self::Kiro,
            "fx" => Self::Fx,
            "agy" | "antigravity" => Self::Antigravity,
            _ => Self::Generic,
        }
    }

    /// `_meta` for `session/new`, `session/load` and `session/resume`.
    pub fn session_meta(self) -> Option<Value> {
        match self {
            Self::Fx => Some(json!({"fx": {"profileMcpServers": true}})),
            _ => None,
        }
    }

    /// Whether to sign in before the first session, not when it fails.
    pub fn signs_in_first(self) -> bool {
        self == Self::Antigravity
    }

    /// Whether a steer can join the running turn (text only).
    pub fn steers(self) -> bool {
        self == Self::Kiro
    }

    /// Whether the agent's `allow_always` outlives the thread, so a
    /// session-wide grant must be kept by the adapter instead.
    pub fn allow_always_persists(self) -> bool {
        self == Self::Kiro
    }

    /// Whether every permission request goes to a person at this access
    /// level, because the agent already decided the rest itself.
    pub fn always_asks(self, access: Access) -> bool {
        self == Self::Fx && access == Access::AutoEdit
    }

    /// Mode ids, by preference, that stand for `access` beyond the common
    /// names [`SessionConfig::wanted_mode`] knows.
    pub fn access_modes(self, access: Access) -> &'static [&'static str] {
        match (self, access) {
            (Self::Fx, Access::AutoEdit) => &["auto", "code"],
            (Self::Fx, Access::Ask | Access::Readonly) => &["ask"],
            _ => &[],
        }
    }

    /// Options the access level sets: `(id, value)`.
    pub fn access_options(self, access: Access) -> Vec<(&'static str, &'static str)> {
        match self {
            Self::Kiro => vec![(KIRO_AUTOPILOT, if access == Access::Full { "on" } else { "off" })],
            _ => Vec::new(),
        }
    }

    /// Whether a `session/update` should be ignored: Grok's replayed history
    /// and its empty keep-alive chunks.
    pub fn ignores_update(self, params: &Value) -> bool {
        if is_replay(params) {
            return true;
        }
        if self != Self::Grok {
            return false;
        }
        let Some(update) = params.get("update") else { return false };
        let kind = str_of(update, "sessionUpdate").unwrap_or_default();
        matches!(kind.as_str(), "agent_message_chunk" | "agent_thought_chunk")
            && update.get("content").and_then(|c| c.get("text")).and_then(|t| t.as_str()) == Some("")
    }

    /// Whether a finished tool update is a cancellation, not a failure.
    pub fn tool_cancelled(self, update: &Value) -> bool {
        if self != Self::Fx {
            return false;
        }
        let first = update
            .get("content")
            .and_then(|c| c.as_array())
            .and_then(|c| c.first())
            .and_then(|block| block.get("content").or(Some(block)))
            .and_then(|c| c.get("text"))
            .and_then(|t| t.as_str())
            .map(str::trim);
        match first {
            Some(text) if text == "Cancelled" || text == "Cancelled." => true,
            Some(text) => sonic_rs::from_str::<Value>(text).is_ok_and(|v| {
                let error = v.get("error");
                error.and_then(|e| e.get("code")).and_then(|c| c.as_str()) == Some("Cancelled")
                    || error.and_then(|e| e.get("details")).and_then(|d| d.get("error")).and_then(|c| c.as_str())
                        == Some("Cancelled")
            }),
            None => false,
        }
    }

    /// Whether an `authenticate` or session error means "sign in first".
    pub fn needs_sign_in(self, code: i64, message: &str) -> bool {
        self == Self::Antigravity && (code == -32000 || (code == -32603 && message.starts_with(ANTIGRAVITY_NO_BROWSER)))
    }
}

/// Whether a `session/update` replays history (`_meta.isReplay`).
pub fn is_replay(params: &Value) -> bool {
    params.get("_meta").and_then(|m| m.get("isReplay")).and_then(|v| v.as_bool()) == Some(true)
}

/// Models and modes an agent reported in its `initialize` result's `_meta`
/// (`modelState`, `modeState`, shaped like a session's `models` and
/// `modes`), for sessions that report none.
pub fn initialize_config(result: &Value) -> SessionConfig {
    let Some(meta) = result.get("_meta") else { return SessionConfig::default() };
    let null = Value::default();
    let models = meta.get("modelState").unwrap_or(&null);
    let modes = meta.get("modeState").unwrap_or(&null);
    SessionConfig::from_result(&json!({"models": models, "modes": modes}))
}

/// The sign-in link in a line the Antigravity CLI printed, if it is one.
pub fn sign_in_link(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix(ANTIGRAVITY_LINK_PREFIX)?.trim();
    (rest.starts_with("https://") && rest.len() <= 16_384 && !rest.contains(char::is_whitespace)).then(|| rest.to_owned())
}

/// Kiro's acknowledgement of a steer: `{queued: true, messageId}`.
pub fn steer_queued(result: &Value) -> bool {
    result.get("queued").and_then(|q| q.as_bool()) == Some(true)
}

/// Whether a `session_info_update` says Kiro's model read a steer.
pub fn steering_injected(update: &Value) -> bool {
    update.get("_meta").and_then(|m| m.get("kiro")).and_then(|k| k.get("kind")).and_then(|k| k.as_str())
        == Some("steering_injected")
}

const STEERING_NOTE: &str = "[STEERING steer-";

/// Drops the `[STEERING steer-…: …]` note Kiro's model writes after a steer
/// from streamed text. A chunk end that could be the start of the note is
/// held back until the next chunk shows whether it is.
#[derive(Debug, Default)]
pub struct SteeringNoteFilter {
    armed: bool,
    held: String,
    in_note: bool,
}

impl SteeringNoteFilter {
    /// A steer was injected: watch for its note.
    pub fn arm(&mut self) {
        self.armed = true;
    }

    /// The text of `chunk` to show.
    pub fn filter(&mut self, chunk: &str) -> String {
        if !self.armed {
            return chunk.to_owned();
        }
        let mut text = std::mem::take(&mut self.held);
        text.push_str(chunk);
        let mut out = String::new();
        loop {
            if self.in_note {
                match text.find(']') {
                    Some(end) => {
                        self.in_note = false;
                        self.armed = false;
                        text = text[end + 1..].to_owned();
                        out.push_str(&text);
                        return out;
                    }
                    None => return out,
                }
            }
            if let Some(start) = text.find(STEERING_NOTE) {
                out.push_str(text[..start].trim_end_matches([' ', '\n']));
                text = text[start + STEERING_NOTE.len()..].to_owned();
                self.in_note = true;
                continue;
            }
            let keep = prefix_len(&text);
            let mut cut = text.len() - keep;
            if keep > 0 {
                // The space before a note goes with it.
                cut = text[..cut].trim_end_matches([' ', '\n']).len();
            }
            out.push_str(&text[..cut]);
            self.held = text[cut..].to_owned();
            return out;
        }
    }

    /// Text held back at the end of a block.
    pub fn flush(&mut self) -> String {
        self.in_note = false;
        self.armed = false;
        std::mem::take(&mut self.held)
    }
}

/// Length of the longest end of `text` that could grow into the note.
fn prefix_len(text: &str) -> usize {
    (1..STEERING_NOTE.len().min(text.len() + 1))
        .rev()
        .find(|&n| text.is_char_boundary(text.len() - n) && STEERING_NOTE.starts_with(&text[text.len() - n..]))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flavour_comes_from_the_program_name() {
        assert_eq!(Flavour::of(Some(Path::new("/usr/local/bin/grok"))), Flavour::Grok);
        assert_eq!(Flavour::of(Some(Path::new("kiro-cli"))), Flavour::Kiro);
        assert_eq!(Flavour::of(Some(Path::new(r"C:\tools\fx.exe"))), Flavour::Fx);
        assert_eq!(Flavour::of(Some(Path::new("agy"))), Flavour::Antigravity);
        assert_eq!(Flavour::of(Some(Path::new("gemini"))), Flavour::Generic);
        assert_eq!(Flavour::of(None), Flavour::Generic);
    }

    #[test]
    fn grok_replays_and_keepalives_are_ignored() {
        let replay = json!({"_meta": {"isReplay": true}, "update": {"sessionUpdate": "tool_call", "toolCallId": "t"}});
        assert!(Flavour::Generic.ignores_update(&replay), "a marked replay is history for every agent");
        let empty = json!({"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": ""}}});
        assert!(Flavour::Grok.ignores_update(&empty));
        assert!(!Flavour::Generic.ignores_update(&empty));
        let live = json!({"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}});
        assert!(!Flavour::Grok.ignores_update(&live));
    }

    #[test]
    fn models_and_modes_can_come_from_the_handshake() {
        let result = json!({"_meta": {
            "modelState": {"currentModelId": "grok-4", "availableModels": [{"modelId": "grok-4", "name": "Grok 4"}, {"modelId": "grok-3"}]},
            "modeState": {"currentModeId": "code", "availableModes": [{"id": "code", "name": "Code"}, {"id": "plan", "name": "Plan"}]}
        }});
        let config = initialize_config(&result);
        let models = config.models.unwrap();
        assert_eq!(models.current, "grok-4");
        assert_eq!(models.choices.len(), 2);
        assert_eq!(config.modes.unwrap().choices[1].id, "plan");
        assert_eq!(initialize_config(&json!({"agentInfo": {}})), SessionConfig::default());
    }

    #[test]
    fn fx_sessions_ask_for_the_users_mcp_servers_and_map_access_to_modes() {
        assert_eq!(Flavour::Fx.session_meta().unwrap()["fx"]["profileMcpServers"].as_bool(), Some(true));
        assert!(Flavour::Generic.session_meta().is_none());
        assert_eq!(Flavour::Fx.access_modes(Access::AutoEdit), ["auto", "code"]);
        assert!(Flavour::Fx.always_asks(Access::AutoEdit));
        assert!(!Flavour::Fx.always_asks(Access::Full));
    }

    #[test]
    fn fx_cancelled_tools_are_told_apart_from_failures() {
        let cancelled = json!({"status": "failed", "content": [{"type": "content", "content": {"type": "text", "text": "Cancelled."}}]});
        assert!(Flavour::Fx.tool_cancelled(&cancelled));
        let coded = json!({"content": [{"type": "content", "content": {"type": "text", "text": "{\"error\":{\"code\":\"Cancelled\"}}"}}]});
        assert!(Flavour::Fx.tool_cancelled(&coded));
        let failed = json!({"content": [{"type": "content", "content": {"type": "text", "text": "{\"error\":{\"code\":\"ENOENT\"}}"}}]});
        assert!(!Flavour::Fx.tool_cancelled(&failed));
        assert!(!Flavour::Generic.tool_cancelled(&cancelled));
    }

    #[test]
    fn kiro_autopilot_follows_full_access_only() {
        assert_eq!(Flavour::Kiro.access_options(Access::Full), [(KIRO_AUTOPILOT, "on")]);
        assert_eq!(Flavour::Kiro.access_options(Access::AutoEdit), [(KIRO_AUTOPILOT, "off")]);
        assert!(Flavour::Generic.access_options(Access::Full).is_empty());
        assert!(Flavour::Kiro.allow_always_persists());
    }

    #[test]
    fn antigravity_sign_in_links_and_errors_are_recognised() {
        let line = "Open the following link to authenticate the ACP server: https://accounts.google.com/o/oauth2/auth?x=1";
        assert_eq!(sign_in_link(line).as_deref(), Some("https://accounts.google.com/o/oauth2/auth?x=1"));
        assert_eq!(sign_in_link("Open the following link to authenticate the ACP server: http://evil"), None);
        assert_eq!(sign_in_link("hello"), None);
        assert!(Flavour::Antigravity.needs_sign_in(-32603, "No browser is available here to sign in"));
        assert!(Flavour::Antigravity.needs_sign_in(-32000, "auth required"));
        assert!(!Flavour::Antigravity.needs_sign_in(-32603, "Internal error"));
        assert!(!Flavour::Generic.needs_sign_in(-32000, ""));
    }

    #[test]
    fn the_steering_note_is_dropped_even_across_chunks() {
        let mut filter = SteeringNoteFilter::default();
        assert_eq!(filter.filter("before [STEERING steer-1: x]"), "before [STEERING steer-1: x]", "not armed");
        filter.arm();
        let mut out = String::new();
        for chunk in ["Done. [STE", "ERING steer-4f: use ", "tabs] ", "Next."] {
            out.push_str(&filter.filter(chunk));
        }
        out.push_str(&filter.flush());
        assert_eq!(out, "Done. Next.");

        let mut filter = SteeringNoteFilter::default();
        filter.arm();
        let mut out = filter.filter("a [ST");
        out.push_str(&filter.filter("op] b"));
        out.push_str(&filter.flush());
        assert_eq!(out, "a [STop] b", "a held prefix that isn't the note comes back");
    }

    #[test]
    fn kiro_steer_acknowledgements_are_read() {
        assert!(steer_queued(&json!({"queued": true, "messageId": "m1"})));
        assert!(!steer_queued(&json!({})));
        assert!(steering_injected(&json!({"_meta": {"kiro": {"kind": "steering_injected", "messageId": "m1"}}})));
        assert!(!steering_injected(&json!({"_meta": {"kiro": {"kind": "other"}}})));
    }
}
