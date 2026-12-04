//! The domain model: projects, threads, timeline items and agent requests.
//!
//! These are record types shared by the engine, the disk log and every
//! client. They are deliberately plain data with public fields; behavior lives
//! in the engine and presentation in the client.

use bitcode::{Decode, Encode};

use crate::ids::*;

/// A repository or folder the user works in. Always an existing local
/// checkout: Orbit never clones or asks for a hosting account.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub path: String,
    /// Position in the sidebar, user-controlled.
    pub order: i64,
    pub scripts: ProjectScripts,
    /// The default branch new worktrees fork from; detected when added.
    pub base_branch: Option<String>,
}

/// Commands that prepare and clean up a worktree, and the project's run
/// targets (dev servers, tests).
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectScripts {
    pub setup: Option<String>,
    pub teardown: Option<String>,
    pub run: Vec<RunScript>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RunScript {
    pub name: String,
    pub command: String,
}

/// Which agent runtime (driver) a thread talks to. A thread names a
/// configured [`crate::settings::ProviderInstance`] of one of these; most users only have the
/// built-in instance of each, whose id is [`ProviderKind::id`].
///
/// New runtimes are appended. Records on disk hold exactly one kind per
/// frame, and logs written before this enum grew are read through
/// [`crate::legacy`], so old data stays readable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ProviderKind {
    #[default]
    Claude,
    Codex,
    /// Any Agent Client Protocol agent (Gemini CLI, Grok, Kiro, Cursor…),
    /// launched by its instance's command and arguments.
    Acp,
    /// `opencode serve`, over HTTP and server-sent events.
    OpenCode,
    /// `pi --mode rpc`, over JSON lines.
    Pi,
}

impl ProviderKind {
    /// Whether the agent can stop one subagent or background command
    /// without stopping its turn (Claude Code's `stop_task`).
    pub fn stops_tasks(self) -> bool {
        self == ProviderKind::Claude
    }

    pub const ALL: [ProviderKind; 5] =
        [ProviderKind::Claude, ProviderKind::Codex, ProviderKind::Acp, ProviderKind::OpenCode, ProviderKind::Pi];

    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::Claude => "Claude Code",
            ProviderKind::Codex => "Codex",
            ProviderKind::Acp => "ACP agent",
            ProviderKind::OpenCode => "OpenCode",
            ProviderKind::Pi => "Pi",
        }
    }

    /// The id of this runtime's built-in instance.
    pub fn id(self) -> &'static str {
        match self {
            ProviderKind::Claude => "claude",
            ProviderKind::Codex => "codex",
            ProviderKind::Acp => "acp",
            ProviderKind::OpenCode => "opencode",
            ProviderKind::Pi => "pi",
        }
    }

    /// The environment variable that points the runtime at another
    /// configuration (and so another signed-in account), if it has one.
    pub fn config_dir_env(self) -> Option<&'static str> {
        match self {
            ProviderKind::Claude => Some("CLAUDE_CONFIG_DIR"),
            ProviderKind::Codex => Some("CODEX_HOME"),
            ProviderKind::OpenCode => Some("OPENCODE_CONFIG_DIR"),
            ProviderKind::Pi => Some("PI_CODING_AGENT_DIR"),
            ProviderKind::Acp => None,
        }
    }
}

/// One adjustable option of a model, as the provider reports it at runtime
/// (reasoning effort, fast mode, thinking on/off…). Orbit never hardcodes the
/// list: Claude Code describes its models in its `initialize` response and
/// Codex in `model/list`, and the composer renders whatever comes back.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct OptionDescriptor {
    /// Stable id the provider adapter understands, e.g. `effort`.
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub kind: OptionKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum OptionKind {
    /// Pick one of `choices`.
    Select { choices: Vec<OptionChoice> },
    /// On or off.
    Toggle { default: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct OptionChoice {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub is_default: bool,
}

/// A chosen value for one [`OptionDescriptor`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct OptionValue {
    pub id: String,
    pub value: OptionSetting,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum OptionSetting {
    Choice(String),
    Toggle(bool),
}

impl OptionDescriptor {
    /// The provider's default for this option.
    pub fn default_setting(&self) -> OptionSetting {
        match &self.kind {
            OptionKind::Select { choices } => OptionSetting::Choice(
                choices
                    .iter()
                    .find(|c| c.is_default)
                    .or(choices.first())
                    .map(|c| c.id.clone())
                    .unwrap_or_default(),
            ),
            OptionKind::Toggle { default } => OptionSetting::Toggle(*default),
        }
    }
}

/// Turns a provider id such as `xhigh` or `extra_high` into interface copy
/// (`Extra high`) when the provider supplies only ids. Sentence case, per the
/// interface-language rules.
pub fn humanize_id(id: &str) -> String {
    let spaced = match id {
        "xhigh" => "extra high".to_owned(),
        "xlow" => "extra low".to_owned(),
        _ => id.replace(['_', '-'], " "),
    };
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Whether the agent acts or first proposes a plan for approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Mode {
    #[default]
    Build,
    Plan,
}

/// What the agent may do without asking. New threads never start at `Full`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Access {
    Readonly,
    #[default]
    Ask,
    AutoEdit,
    Full,
    /// The agent's own automatic review approves routine actions and asks
    /// about risky ones (Claude Code's `auto` permission mode, Codex's
    /// auto-review). Ranks between `AutoEdit` and `Full`; agents without a
    /// review ask instead (see [`Access::fallback`]). Appended last so the
    /// logged variant indices stay.
    Auto,
}

impl Access {
    /// Every level, least to most trusting.
    pub const ALL: [Access; 5] = [Access::Readonly, Access::Ask, Access::AutoEdit, Access::Auto, Access::Full];

    pub fn label(self) -> &'static str {
        match self {
            Access::Readonly => "Readonly",
            Access::Ask => "Ask first",
            Access::AutoEdit => "Auto-edit",
            Access::Auto => "Auto",
            Access::Full => "Full access",
        }
    }

    /// How much the level lets the agent do without asking: 0 (Readonly)
    /// to 4 (Full access).
    pub fn rank(self) -> u8 {
        match self {
            Access::Readonly => 0,
            Access::Ask => 1,
            Access::AutoEdit => 2,
            Access::Auto => 3,
            Access::Full => 4,
        }
    }

    /// The id used in files and on the command line (`readonly`, `ask`,
    /// `auto-edit`, `auto`, `full`).
    pub fn id(self) -> &'static str {
        match self {
            Access::Readonly => "readonly",
            Access::Ask => "ask",
            Access::AutoEdit => "auto-edit",
            Access::Auto => "auto",
            Access::Full => "full",
        }
    }

    /// Reads [`Access::id`], also accepting T3 Code's runtime mode names
    /// (`approval-required`, `auto-accept-edits`, `full-access`).
    pub fn from_id(id: &str) -> Option<Access> {
        Some(match id.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "readonly" | "read-only" => Access::Readonly,
            "ask" | "approval-required" | "supervised" => Access::Ask,
            "auto-edit" | "autoedit" | "auto-accept-edits" => Access::AutoEdit,
            "auto" => Access::Auto,
            "full" | "full-access" => Access::Full,
            _ => return None,
        })
    }

    /// This level, lowered to `cap` when it is above it.
    pub fn capped(self, cap: Option<Access>) -> Access {
        match cap {
            Some(cap) if self.rank() > cap.rank() => cap,
            _ => self,
        }
    }

    /// What `kind` actually does at this level when it can't do it as
    /// asked: the level it behaves as and why, in one sentence for the
    /// access menu. `None` when the agent runs the level as it is.
    pub fn fallback(self, kind: ProviderKind) -> Option<(Access, &'static str)> {
        match (kind, self) {
            (ProviderKind::Claude | ProviderKind::Codex, _) => None,
            (ProviderKind::OpenCode, Access::Auto) => {
                Some((Access::AutoEdit, "OpenCode has no automatic review: it edits freely and asks before commands."))
            }
            (ProviderKind::Acp, Access::Auto) => Some((
                Access::Ask,
                "Uses the agent’s own auto mode when it has one; otherwise it asks, as in Ask first.",
            )),
            (ProviderKind::Pi, Access::Auto | Access::AutoEdit | Access::Ask) => Some((
                Access::Full,
                "Pi has no approval step: Orbit asks once before the first prompt, then Pi runs freely.",
            )),
            _ => None,
        }
    }
}

/// The model and behavior a thread runs with. The last used config becomes
/// the default for the next thread.
#[derive(Clone, Debug, PartialEq, Eq, Default, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ThreadConfig {
    pub provider: ProviderKind,
    /// Provider model slug; empty means the provider's default.
    pub model: String,
    /// Values for the model's reported options. An option that is absent
    /// uses the provider's default; values for options the model does not
    /// report are ignored, so switching models never sends invalid flags.
    pub options: Vec<OptionValue>,
    pub mode: Mode,
    pub access: Access,
    /// The [`crate::settings::ProviderInstance`] the thread runs on; empty means the
    /// built-in instance of `provider`.
    pub instance: String,
}

impl ThreadConfig {
    /// The id of the instance this config runs on.
    pub fn instance_id(&self) -> &str {
        if self.instance.is_empty() { self.provider.id() } else { &self.instance }
    }

    /// Whether two configs run on the same instance.
    pub fn same_instance(&self, other: &ThreadConfig) -> bool {
        self.provider == other.provider && self.instance_id() == other.instance_id()
    }
}

/// Where the thread's agent works.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Workspace {
    /// The checked-out branch, when known.
    pub branch: Option<String>,
    /// Absolute path of the thread's own worktree, if it has one.
    pub worktree: Option<String>,
    /// First port of the range reserved for this worktree's services.
    pub port_base: Option<u16>,
}

/// What a thread is doing. `Waiting` (on the user) is never shown like
/// `Running`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ThreadStatus {
    #[default]
    Idle,
    Starting,
    Running,
    /// Blocked on a request only the user can answer.
    Waiting,
    /// The provider's quota is exhausted until `resets_ms` (0 when unknown).
    RateLimited { resets_ms: u64 },
    Failed { message: String },
}

impl ThreadStatus {
    pub fn is_busy(&self) -> bool {
        matches!(self, ThreadStatus::Starting | ThreadStatus::Running | ThreadStatus::Waiting)
    }
}

/// Token, cost and context accounting, cumulative for a thread or per turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Cost in millionths of a US dollar.
    pub cost_micros: u64,
    /// Tokens in the context window after the last turn.
    pub context_tokens: u64,
    /// Size of the model's context window, 0 when unknown.
    pub context_window: u64,
}

impl Usage {
    pub fn add_turn(&mut self, turn: &Usage) {
        self.input_tokens += turn.input_tokens;
        self.output_tokens += turn.output_tokens;
        self.cache_read_tokens += turn.cache_read_tokens;
        self.cache_write_tokens += turn.cache_write_tokens;
        self.cost_micros += turn.cost_micros;
        if turn.context_tokens > 0 {
            self.context_tokens = turn.context_tokens;
        }
        if turn.context_window > 0 {
            self.context_window = turn.context_window;
        }
    }

    /// Context fill in `0.0..=1.0`, or `None` when the window is unknown.
    pub fn context_fill(&self) -> Option<f32> {
        (self.context_window > 0)
            .then(|| (self.context_tokens as f32 / self.context_window as f32).clamp(0.0, 1.0))
    }
}

/// A conversation with one agent. Small: the timeline lives in its own log
/// and is loaded only when the thread is opened.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Thread {
    pub id: ThreadId,
    /// `None` for a scratch thread outside any project.
    pub project: Option<ProjectId>,
    pub title: String,
    pub config: ThreadConfig,
    pub workspace: Workspace,
    pub status: ThreadStatus,
    pub created_ms: u64,
    pub updated_ms: u64,
    /// The provider's own session id, used to resume.
    pub session: Option<String>,
    /// The thread this one was forked from, or the parent of a subagent.
    pub parent: Option<ThreadId>,
    pub archived: bool,
    pub pinned: bool,
    /// The latest result has not been seen.
    pub unread: bool,
    pub usage: Usage,
    pub turns: u32,
    /// Messages queued to send after the current turn.
    pub queued: u32,
    /// Unanswered agent requests, kept on the thread record so the inbox
    /// can show every request across threads without loading timelines.
    pub pending: Vec<PendingRequest>,
    /// Done for now: kept, searchable, out of the active list. Any new
    /// message un-settles the thread.
    pub settled_ms: Option<u64>,
    /// Hidden until this time (Unix ms). The thread keeps running; it wakes
    /// early when it needs the user or fails.
    pub snoozed_until: Option<u64>,
    /// Woke from a snooze and the user has not looked yet.
    pub woke: bool,
    /// A side chat (`/side`, `/btw`): a short conversation beside
    /// [`Self::parent`], shown in its panel and left out of every list.
    /// Schema 6.
    pub side: bool,
    /// Pull requests and issues this thread works on, found or linked by
    /// hand. Schema 6.
    pub links: Vec<ThreadLink>,
}

/// A pull request or issue a thread is linked to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ThreadLink {
    pub kind: LinkKind,
    /// The item's web address; it identifies the link.
    pub url: String,
    /// How the host names it: `#123`, `!45`, `ENG-7`.
    pub key: String,
    pub title: String,
    /// Linked by the user (kept until unlinked), not found from the branch
    /// or the agent's output.
    pub manual: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum LinkKind {
    #[default]
    PullRequest,
    Issue,
}

/// An unanswered request as the inbox shows it.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PendingRequest {
    pub item: ItemId,
    pub request: AgentRequest,
    pub created_ms: u64,
}

/// One entry of a thread's timeline.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Item {
    pub id: ItemId,
    pub turn: u32,
    pub status: ItemStatus,
    pub body: ItemBody,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ItemStatus {
    Streaming,
    Done,
    Failed,
    Cancelled,
    /// A user message waiting for the current turn to finish.
    Queued,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ItemBody {
    User(UserMessage),
    Assistant { text: String },
    Reasoning { text: String },
    Tool(ToolCall),
    Plan { steps: Vec<PlanStep> },
    Request(AgentRequest),
    Notice { level: NoticeLevel, text: String },
    TurnEnd(TurnSummary),
    /// The thread moved to another agent, which received this summary of
    /// the conversation so far.
    Handoff(Handoff),
    /// A turning point in the thread's life, drawn as a divider (a new
    /// session, a fork, a compaction). Appended after schema 6's last
    /// variant, so older logs decode unchanged.
    Lifecycle(Lifecycle),
    /// Something the agent handed the user through Orbit's own tools
    /// (`send_to_user`, `send_attachments`, `render_html`): a message,
    /// files, or a visual reply. Appended after `Lifecycle`.
    Delivery(Delivery),
}

/// What an agent sent the user with Orbit's agent tools
/// ([`crate::AgentToolCommand`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Delivery {
    pub kind: DeliveryKind,
    /// A short label (a visual reply's title, what the files are); may be
    /// empty.
    pub title: String,
    /// The message, in Markdown; may be empty for files.
    pub text: String,
    /// The files sent, stored in the blob store. A visual reply's page is
    /// its first attachment (`text/html`).
    pub attachments: Vec<Attachment>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum DeliveryKind {
    /// `send_to_user`: a message shown as the agent's own.
    #[default]
    Message,
    /// `send_attachments`: files for the user to open or save.
    Files,
    /// `render_html`: a page drawn for the user, opened sandboxed.
    Html,
}

/// What a [`ItemBody::Lifecycle`] row marks.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Lifecycle {
    /// `/clear`: the agent starts a fresh session and no longer sees the
    /// messages above.
    NewSession,
    /// This thread began as a copy of `thread` up to here.
    ForkedFrom { thread: ThreadId, title: String },
    /// A fork of this thread, `thread`, was made at this point.
    ForkedInto { thread: ThreadId, title: String },
    /// The provider compacted the conversation to free context. Token
    /// counts are 0 when the provider didn't report them; `auto` when it
    /// compacted on its own rather than when asked.
    Compacted { before: u64, after: u64, auto: bool },
    /// The message that follows was waiting in the queue and was sent into
    /// the running turn ("Send now").
    FromQueue,
    /// What the fork `thread` did since it was forked was brought back here.
    MergedFrom { thread: ThreadId, title: String },
    /// This fork was merged back into `thread`.
    MergedInto { thread: ThreadId, title: String },
    /// The thread moved to another project; from here on it works in that
    /// project's folder.
    MovedProject { from: String, to: String },
}

impl Lifecycle {
    /// The row's words, as plain text (the CLI, search, transcripts).
    pub fn label(&self) -> String {
        match self {
            Lifecycle::NewSession => "New session: the agent starts fresh and no longer sees the messages above.".into(),
            Lifecycle::ForkedFrom { title, .. } => format!("Forked from “{title}”"),
            Lifecycle::ForkedInto { title, .. } => format!("Conversation forked into “{title}”"),
            Lifecycle::Compacted { before, after, auto } => {
                let how = if *auto { "Conversation compacted automatically" } else { "Conversation compacted" };
                match (*before, *after) {
                    (0, _) => how.to_owned(),
                    (before, 0) => format!("{how} ({} tokens before)", compact_count(before)),
                    (before, after) => format!("{how}: {} → {} tokens", compact_count(before), compact_count(after)),
                }
            }
            Lifecycle::FromQueue => "Sent from the queue into the running turn".into(),
            Lifecycle::MergedFrom { title, .. } => format!("Merged back from the fork “{title}”"),
            Lifecycle::MergedInto { title, .. } => format!("Merged back into “{title}”"),
            Lifecycle::MovedProject { from, to } => format!("Moved from {from} to {to}"),
        }
    }
}

/// `27445` as `27.4K`, `1192` as `1.2K`, `950` as `950`.
fn compact_count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}K", n as f64 / 1_000.0).replace(".0K", "K"),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0).replace(".0M", "M"),
    }
}

/// The context handed to a new agent when a thread switches provider or
/// account mid-conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Handoff {
    /// Display names of the previous and the new instance.
    pub from: String,
    pub to: String,
    /// Turns the summary covers in full, and turns condensed or left out to
    /// stay within the budget.
    pub turns: u32,
    pub condensed: u32,
    /// Estimated size of `context` in tokens.
    pub tokens: u32,
    /// Exactly what the new agent receives before the next message.
    pub context: String,
}

#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct UserMessage {
    pub text: String,
    pub attachments: Vec<Attachment>,
    /// Sent into a running turn instead of after it.
    pub steer: bool,
}

/// A file or image the user attached, stored once by content hash.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    /// Hex BLAKE3 of the content; the blob store key.
    pub hash: String,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ToolKind {
    Command,
    Read,
    Edit,
    Search,
    Web,
    /// A subagent task.
    Task,
    Mcp,
    Todo,
    Other,
}

/// Bytes of tool output kept on an item; the full output is a blob.
pub const INLINE_OUTPUT: usize = 64 * 1024;

/// Appends streamed tool output, keeping only the last [`INLINE_OUTPUT`]
/// bytes: the end of a long build log is what explains it. Engine and
/// clients apply the same rule to the same deltas, so they agree on the text.
pub fn append_output_tail(output: &mut String, delta: &str) {
    output.push_str(delta);
    if output.len() > INLINE_OUTPUT {
        output.replace_range(..tail_start(output, INLINE_OUTPUT), "");
    }
}

/// The last `max` bytes of `text`, starting at a line break when one is
/// near, else at a character boundary.
pub fn output_tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    &text[tail_start(text, max)..]
}

fn tail_start(text: &str, max: usize) -> usize {
    let mut cut = text.len() - max;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    // Start on a whole line when one begins within the next 512 bytes.
    match text[cut..].bytes().take(512).position(|b| b == b'\n') {
        Some(nl) => cut + nl + 1,
        None => cut,
    }
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ToolCall {
    /// The provider's id for the call, used to match its result.
    pub call_id: String,
    pub kind: ToolKind,
    pub name: String,
    /// One-line human summary, e.g. `cargo test -p core` or `src/main.rs`.
    pub title: String,
    /// The raw input as compact JSON.
    pub input: String,
    /// Output, cut to its last [`INLINE_OUTPUT`] bytes; when it was cut,
    /// the full output is the blob `output_blob`.
    pub output: String,
    pub output_blob: Option<String>,
    pub exit_code: Option<i32>,
    pub files: Vec<FileChange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct FileChange {
    pub path: String,
    pub kind: ChangeKind,
    pub additions: u32,
    pub deletions: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PlanStep {
    pub text: String,
    pub state: StepState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum StepState {
    Pending,
    Active,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// Something the agent cannot continue without.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AgentRequest {
    pub id: RequestId,
    /// The provider's id for the request, echoed back with the decision.
    pub provider_ref: String,
    pub kind: RequestKind,
    pub resolution: Option<Decision>,
    /// Answers the provider offers besides Orbit's own (its labels for
    /// allow and deny, "always", or options of its own), in its order.
    /// Empty when it offers none. Schema 6.
    pub choices: Vec<RequestChoice>,
}

/// One answer a provider offers for a request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RequestChoice {
    /// The provider's id for it, sent back when it is chosen.
    pub id: String,
    pub label: String,
    pub kind: ChoiceKind,
}

/// What choosing a [`RequestChoice`] amounts to, so the interface can
/// place and color it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ChoiceKind {
    #[default]
    Allow,
    AllowForSession,
    AllowAlways,
    Deny,
    Cancel,
    Other,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum RequestKind {
    /// Run a shell command.
    Command { command: String, cwd: String, reason: String },
    /// Write or edit a file; `diff` previews the change.
    FileChange { path: String, diff: String },
    /// Any other tool, with its raw JSON input.
    Tool { name: String, input: String },
    /// A question with optional suggested answers. Answer with
    /// [`Decision::Answer`]: a suggested option's label, or free text. When
    /// `multi_select` is set, put each chosen label on its own line.
    /// `header` is a short label for the question (empty when none);
    /// schema 6.
    Question { header: String, question: String, options: Vec<QuestionOption>, multi_select: bool },
    /// Leave plan mode and carry out this plan.
    Plan { plan: String },
    /// A secret value the agent needs (an API key, a password), asked for
    /// with Orbit's `request_secret` tool. `name` is the variable-like name
    /// it goes by; answer with [`Decision::Secret`]. Appended after `Plan`.
    Secret { name: String, prompt: String },
    /// Link another machine to this host so agents here can start, message
    /// and wait on threads there (`request_link`). `machine` is the name
    /// the agent asked for, empty to let the user choose. Answer with
    /// [`Decision::Link`].
    Link { machine: String, reason: String },
}

/// A suggested answer to a question: its label (what is sent back when it
/// is chosen) and the agent's explanation of it, which may be empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
    /// What choosing it looks like (Markdown: code, a mock-up), shown
    /// beside the options; empty when none. Schema 6.
    pub preview: String,
}

impl QuestionOption {
    pub fn new(label: impl Into<String>, description: impl Into<String>) -> Self {
        Self { label: label.into(), description: description.into(), preview: String::new() }
    }
}

impl From<String> for QuestionOption {
    fn from(label: String) -> Self {
        Self { label, ..Default::default() }
    }
}

impl From<&str> for QuestionOption {
    fn from(label: &str) -> Self {
        label.to_owned().into()
    }
}

/// `Debug` hides a secret's value and a pairing code.
#[derive(Clone, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Decision {
    Allow,
    /// Allow this and similar requests for the rest of the session.
    AllowForSession,
    Deny { feedback: String },
    Answer { text: String },
    /// Allow this and similar requests from now on, past this session: the
    /// provider keeps the rule (its "always allow").
    AllowAlways,
    /// Decline and stop the turn.
    Cancel,
    /// One of the request's own [`AgentRequest::choices`], by its id.
    Choose { id: String },
    /// The value for a [`RequestKind::Secret`]; with `save` it is kept in
    /// the host's keychain for the next request of the same name. Never
    /// logged: the timeline records it as [`Decision::Allow`].
    Secret { value: String, save: bool },
    /// The machine for a [`RequestKind::Link`]. Logged as
    /// [`Decision::Allow`]. Boxed, like [`Decision::AnswerWith`], so every
    /// item stays small.
    Link(Box<LinkAnswer>),
    /// An answer to a question with files attached to it (stored blobs);
    /// the agent receives the text followed by where each file is.
    AnswerWith(Box<FilesAnswer>),
}

/// Why Orbit closed a request without an answer. On the wire and in the
/// logs it is a [`Decision::Deny`] whose feedback is the reason's own
/// fixed words ([`UnansweredReason::feedback`]), the record older versions
/// already write and read; build it with [`Decision::unanswered`] and read
/// it back with [`Decision::unanswered_reason`] rather than by the words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnansweredReason {
    /// Orbit (or its host) restarted while the request waited, and the
    /// agent that asked went with it.
    Restarted,
    /// The agent took the request back before anyone answered.
    Withdrawn,
}

impl UnansweredReason {
    pub const ALL: [UnansweredReason; 2] = [UnansweredReason::Restarted, UnansweredReason::Withdrawn];

    /// The feedback its [`Decision::Deny`] carries. Fixed: logs hold it.
    pub const fn feedback(self) -> &'static str {
        match self {
            UnansweredReason::Restarted => "Orbit restarted before this was answered.",
            UnansweredReason::Withdrawn => "Withdrawn by the agent.",
        }
    }

    /// How a request closed for it reads where its answer shows.
    pub const fn summary(self) -> &'static str {
        match self {
            UnansweredReason::Restarted => "Not answered: Orbit restarted",
            UnansweredReason::Withdrawn => "Withdrawn by the agent",
        }
    }
}

/// The machine a [`Decision::Link`] links: its name, address and the
/// pairing code (or token) it gave.
#[derive(Clone, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct LinkAnswer {
    pub machine: String,
    pub address: String,
    pub code: String,
}

/// An answer with files ([`Decision::AnswerWith`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct FilesAnswer {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl Decision {
    pub fn link(machine: impl Into<String>, address: impl Into<String>, code: impl Into<String>) -> Decision {
        Decision::Link(Box::new(LinkAnswer { machine: machine.into(), address: address.into(), code: code.into() }))
    }

    pub fn answer_with(text: impl Into<String>, attachments: Vec<Attachment>) -> Decision {
        Decision::AnswerWith(Box::new(FilesAnswer { text: text.into(), attachments }))
    }

    /// A request Orbit closed without an answer, for `reason`. Only ever
    /// logged: the agent that asked never receives it.
    pub fn unanswered(reason: UnansweredReason) -> Decision {
        Decision::Deny { feedback: reason.feedback().to_owned() }
    }

    /// Why Orbit closed the request without an answer, when it did (see
    /// [`Decision::unanswered`]); `None` for anyone's real answer.
    pub fn unanswered_reason(&self) -> Option<UnansweredReason> {
        match self {
            Decision::Deny { feedback } => UnansweredReason::ALL.into_iter().find(|r| feedback.trim() == r.feedback()),
            _ => None,
        }
    }
}

impl std::fmt::Debug for Decision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Decision::Allow => write!(f, "Allow"),
            Decision::AllowForSession => write!(f, "AllowForSession"),
            Decision::Deny { feedback } => f.debug_struct("Deny").field("feedback", feedback).finish(),
            Decision::Answer { text } => f.debug_struct("Answer").field("text", text).finish(),
            Decision::AllowAlways => write!(f, "AllowAlways"),
            Decision::Cancel => write!(f, "Cancel"),
            Decision::Choose { id } => f.debug_struct("Choose").field("id", id).finish(),
            Decision::Secret { save, .. } => f.debug_struct("Secret").field("value", &"<hidden>").field("save", save).finish(),
            Decision::Link(link) => {
                f.debug_struct("Link").field("machine", &link.machine).field("address", &link.address).field("code", &"<hidden>").finish()
            }
            Decision::AnswerWith(answer) => {
                f.debug_struct("AnswerWith").field("text", &answer.text).field("attachments", &answer.attachments).finish()
            }
        }
    }
}

impl Decision {
    /// What the decision amounts to for `request` (a chosen
    /// [`RequestChoice`] by its kind).
    pub fn kind(&self, request: &AgentRequest) -> ChoiceKind {
        match self {
            Decision::Allow => ChoiceKind::Allow,
            Decision::AllowForSession => ChoiceKind::AllowForSession,
            Decision::AllowAlways => ChoiceKind::AllowAlways,
            Decision::Deny { .. } => ChoiceKind::Deny,
            Decision::Cancel => ChoiceKind::Cancel,
            Decision::Answer { .. } | Decision::AnswerWith { .. } => ChoiceKind::Other,
            Decision::Choose { id } => request.choice(id).map(|c| c.kind).unwrap_or(ChoiceKind::Other),
            Decision::Secret { .. } | Decision::Link { .. } => ChoiceKind::Allow,
        }
    }

    /// The decision as the timeline keeps it: a secret's value, a pairing
    /// code and attached files' blobs never reach a log.
    pub fn for_log(&self) -> Decision {
        match self {
            Decision::Secret { .. } | Decision::Link { .. } => Decision::Allow,
            Decision::AnswerWith(answer) => {
                let (text, attachments) = (&answer.text, &answer.attachments);
                let names: Vec<&str> = attachments.iter().map(|a| a.name.as_str()).collect();
                let text = if names.is_empty() { text.clone() } else { format!("{text}\n\nAttached: {}", names.join(", ")) };
                Decision::Answer { text: text.trim().to_owned() }
            }
            d => d.clone(),
        }
    }
}

impl ChoiceKind {
    /// Whether choosing it lets the request go ahead.
    pub fn allows(self) -> bool {
        matches!(self, ChoiceKind::Allow | ChoiceKind::AllowForSession | ChoiceKind::AllowAlways)
    }
}

impl AgentRequest {
    /// The provider's choice with this id.
    pub fn choice(&self, id: &str) -> Option<&RequestChoice> {
        self.choices.iter().find(|c| c.id == id)
    }
}

impl RequestChoice {
    pub fn new(id: impl Into<String>, label: impl Into<String>, kind: ChoiceKind) -> Self {
        Self { id: id.into(), label: label.into(), kind }
    }
}

/// The closing record of a turn.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TurnSummary {
    pub usage: Usage,
    /// The provider's message id at the end of the turn: where a rollback or
    /// fork resumes the provider's own history.
    pub provider_cursor: Option<String>,
    pub duration_ms: u64,
    /// Git tree id of the workspace after the turn; the restore target.
    pub checkpoint: Option<String>,
    /// Git tree id the turn started from (the previous turn's checkpoint, or
    /// the baseline before the first turn). The turn's diff is
    /// `base_checkpoint..checkpoint`.
    pub base_checkpoint: Option<String>,
    pub files: Vec<FileChange>,
    pub interrupted: bool,
}

/// Availability of a provider on this host.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProviderInfo {
    pub kind: ProviderKind,
    pub installed: bool,
    pub version: Option<String>,
    pub signed_in: Option<bool>,
    pub account: Option<String>,
    pub binary: Option<String>,
    pub models: Vec<ModelInfo>,
    pub modes: Vec<ModeInfo>,
    pub slash_commands: Vec<SlashCommand>,
    pub message: Option<String>,
    /// Account quota windows, latest known state.
    pub quota: Vec<QuotaWindow>,
    /// The [`crate::settings::ProviderInstance`] this describes, and its display name.
    pub instance: String,
    pub name: String,
    /// Which of `slash_commands` are skills (by name), for the agents that
    /// say: the composer lists them under `$` and, as a setting chooses, `/`.
    pub skills: Vec<String>,
}

impl ProviderInfo {
    /// Whether this is the instance `config` runs on.
    pub fn serves(&self, config: &ThreadConfig) -> bool {
        self.kind == config.provider && self.instance_id() == config.instance_id()
    }

    pub fn instance_id(&self) -> &str {
        if self.instance.is_empty() { self.kind.id() } else { &self.instance }
    }

    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { self.kind.label() } else { &self.name }
    }
}

/// One rate-limit window of an account (for example the five-hour or
/// seven-day window).
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct QuotaWindow {
    pub window: String,
    /// Share used, 0.0–1.0, when the provider reports it.
    pub utilization: Option<f32>,
    /// Unix time in milliseconds when the window resets; 0 when unknown.
    pub resets_ms: u64,
    /// Requests are being refused until the reset.
    pub rejected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ModelInfo {
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    /// 0 when the provider does not report it.
    pub context_window: u64,
    pub is_default: bool,
    pub options: Vec<OptionDescriptor>,
}

/// An interaction mode the provider supports (for example plan mode), as
/// reported at runtime.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ModeInfo {
    pub mode: Mode,
    pub label: String,
    pub description: Option<String>,
}

/// A slash command or skill the provider exposes, passed through intact.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub argument_hint: String,
}

impl SlashCommand {
    /// The command word a message opens with: `/review the diff` →
    /// `review`. Only the very start counts; `/` later in a message, or a
    /// path (`/usr/bin`), is just text.
    pub fn leading(text: &str) -> Option<&str> {
        let rest = text.trim_start().strip_prefix('/')?;
        let word = rest.split(char::is_whitespace).next().unwrap_or_default();
        (!word.is_empty() && !word.contains('/')).then_some(word)
    }

    /// Whether `text` opens with one of `commands`.
    pub fn opens(text: &str, commands: &[SlashCommand]) -> bool {
        Self::leading(text).is_some_and(|word| commands.iter().any(|c| c.name.eq_ignore_ascii_case(word)))
    }
}

/// Which composer a draft belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum DraftTarget {
    /// The composer that starts a new thread.
    Home,
    Thread(ThreadId),
    /// A prompt set aside in the stash (`mod+s`), by its id: when it was
    /// stashed (Unix ms, made unique). Kept on the host like any draft, so
    /// its attachments stay and every client sees the same stash; the
    /// host keeps up to [`MAX_STASHED`] and refuses more.
    Stash(u64),
}

/// Prompts the stash keeps. A full stash refuses another (it never drops
/// one by itself), as T3 Code's does.
pub const MAX_STASHED: usize = 100;

/// An unsent message, kept on the host so it survives restarts and follows
/// the user to every client of that host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Draft {
    pub text: String,
    /// Stored blobs, including context references (terminal selections,
    /// review comments, thread digests).
    pub attachments: Vec<Attachment>,
    /// When the host last saved it (Unix ms).
    pub updated_ms: u64,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }

    /// Same content, whenever it was saved.
    pub fn same_content(&self, other: &Draft) -> bool {
        self.text == other.text && self.attachments == other.attachments
    }
}

/// A file or folder in a project, as `@` mentions find it.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct FileMatch {
    /// Relative to the workspace root, `/`-separated; folders end in `/`.
    pub path: String,
    pub is_dir: bool,
}

/// The longest message the composer and engine accept, in characters.
pub const MAX_MESSAGE_CHARS: usize = 120_000;
/// Attachments on one message.
pub const MAX_ATTACHMENTS: usize = 100;
/// Largest single image.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// Largest single non-image file.
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// All images of one message together.
pub const MAX_TOTAL_IMAGE_BYTES: u64 = 80 * 1024 * 1024;

/// Whether `mime` is an image the agents can see.
pub fn is_image_mime(mime: &str) -> bool {
    mime.starts_with("image/")
}

/// Checks a message against the limits; the error is interface copy.
pub fn validate_message(text: &str, attachments: &[Attachment]) -> Result<(), String> {
    let chars = text.chars().count();
    if chars > MAX_MESSAGE_CHARS {
        return Err(format!(
            "The message is {} characters over the {} limit. Attach long text as a file instead.",
            group_digits((chars - MAX_MESSAGE_CHARS) as u64),
            group_digits(MAX_MESSAGE_CHARS as u64)
        ));
    }
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(format!("A message can carry up to {MAX_ATTACHMENTS} attachments."));
    }
    let mut images = 0u64;
    for a in attachments {
        validate_attachment(&a.name, &a.mime, a.size)?;
        if is_image_mime(&a.mime) {
            images += a.size;
        }
    }
    if images > MAX_TOTAL_IMAGE_BYTES {
        return Err(format!("Images on one message can add up to {} MB.", MAX_TOTAL_IMAGE_BYTES / (1024 * 1024)));
    }
    Ok(())
}

/// Checks one attachment's size; the error is interface copy.
pub fn validate_attachment(name: &str, mime: &str, size: u64) -> Result<(), String> {
    let (limit, what) = if is_image_mime(mime) { (MAX_IMAGE_BYTES, "Images") } else { (MAX_FILE_BYTES, "Files") };
    if size > limit {
        return Err(format!(
            "“{name}” is {} MB. {what} can be up to {} MB.",
            size.div_ceil(1024 * 1024),
            limit / (1024 * 1024)
        ));
    }
    Ok(())
}

/// `120000` → `120,000`.
pub fn group_digits(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_limits_explain_themselves() {
        assert!(validate_message("hi", &[]).is_ok());
        let long = "a".repeat(MAX_MESSAGE_CHARS + 1234);
        assert_eq!(
            validate_message(&long, &[]).unwrap_err(),
            "The message is 1,234 characters over the 120,000 limit. Attach long text as a file instead."
        );
        let photo = Attachment { name: "photo.png".into(), mime: "image/png".into(), hash: "ab".into(), size: 11 << 20 };
        assert!(validate_message("", &[photo]).unwrap_err().contains("Images can be up to 10 MB"));
        let many: Vec<Attachment> = (0..=MAX_ATTACHMENTS)
            .map(|i| Attachment { name: format!("{i}"), mime: "text/plain".into(), hash: format!("{i}"), size: 1 })
            .collect();
        assert!(validate_message("", &many).is_err());
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1_000), "1,000");
        assert_eq!(group_digits(1_234_567), "1,234,567");
    }

    #[test]
    fn streamed_output_keeps_its_tail_on_line_boundaries() {
        let mut out = String::new();
        for i in 0..20_000 {
            append_output_tail(&mut out, &format!("line {i}\n"));
        }
        assert!(out.len() <= INLINE_OUTPUT);
        assert!(out.ends_with("line 19999\n"));
        assert!(out.starts_with("line "), "starts on a whole line: {:?}", &out[..12]);
        // Multi-byte text never splits a character.
        let wide = "é".repeat(INLINE_OUTPUT);
        assert!(output_tail(&wide, 1001).chars().all(|c| c == 'é'));
        assert_eq!(output_tail("short", 10), "short");
    }

    #[test]
    fn provider_ids_become_sentence_case_copy() {
        assert_eq!(humanize_id("xhigh"), "Extra high");
        assert_eq!(humanize_id("max"), "Max");
        assert_eq!(humanize_id("accept_edits"), "Accept edits");
    }

    #[test]
    fn select_default_prefers_flagged_choice() {
        let choice = |id: &str, is_default| OptionChoice {
            id: id.into(),
            label: humanize_id(id),
            description: None,
            is_default,
        };
        let effort = OptionDescriptor {
            id: "effort".into(),
            label: "Reasoning".into(),
            description: None,
            kind: OptionKind::Select { choices: vec![choice("low", false), choice("high", true)] },
        };
        assert_eq!(effort.default_setting(), OptionSetting::Choice("high".into()));
    }
}

#[cfg(test)]
mod agent_tool_tests {
    use super::*;

    #[test]
    fn a_request_closed_without_an_answer_says_why_in_new_and_old_logs() {
        for reason in UnansweredReason::ALL {
            let closed = Decision::unanswered(reason);
            assert_eq!(closed.unanswered_reason(), Some(reason));
            assert_eq!(closed.for_log().unanswered_reason(), Some(reason));
            let wire = crate::codec::decode::<Decision>(&crate::codec::encode(&closed)).unwrap();
            assert_eq!(wire.unanswered_reason(), Some(reason));
        }
        // What older versions logged reads the same.
        let old = Decision::Deny { feedback: "Orbit restarted before this was answered.".into() };
        assert_eq!(old.unanswered_reason(), Some(UnansweredReason::Restarted));
        let old = Decision::Deny { feedback: "Withdrawn by the agent.".into() };
        assert_eq!(old.unanswered_reason(), Some(UnansweredReason::Withdrawn));
        // The user's own words are theirs, and an empty deny is a deny.
        assert_eq!(Decision::Deny { feedback: "Not now".into() }.unanswered_reason(), None);
        assert_eq!(Decision::Deny { feedback: String::new() }.unanswered_reason(), None);
        assert_eq!(Decision::Cancel.unanswered_reason(), None);
    }

    #[test]
    fn secrets_codes_and_attachments_never_reach_the_log() {
        let secret = Decision::Secret { value: "sk-123".into(), save: true };
        assert_eq!(secret.for_log(), Decision::Allow);
        assert!(!format!("{secret:?}").contains("sk-123"));
        let link = Decision::link("studio", "ws://studio:7420", "ABCD");
        assert_eq!(link.for_log(), Decision::Allow);
        assert!(!format!("{link:?}").contains("ABCD"));
        let attachment = Attachment { name: "shot.png".into(), mime: "image/png".into(), hash: "ab".into(), size: 3 };
        let answer = Decision::answer_with("Like this", vec![attachment]);
        assert_eq!(answer.for_log(), Decision::Answer { text: "Like this\n\nAttached: shot.png".into() });
    }

    #[test]
    fn deliveries_and_new_requests_round_trip() {
        let item = Item {
            id: ItemId(1),
            turn: 1,
            status: ItemStatus::Done,
            body: ItemBody::Delivery(Delivery { kind: DeliveryKind::Html, title: "Chart".into(), text: String::new(), attachments: Vec::new() }),
        };
        assert_eq!(crate::decode::<Item>(&crate::encode(&item)).unwrap(), item);
        for kind in [
            RequestKind::Secret { name: "API_KEY".into(), prompt: "For the deploy".into() },
            RequestKind::Link { machine: String::new(), reason: "Run there".into() },
        ] {
            let request = AgentRequest { id: RequestId(2), provider_ref: "orbit:1".into(), kind, resolution: Some(Decision::Allow), choices: Vec::new() };
            assert_eq!(crate::decode::<AgentRequest>(&crate::encode(&request)).unwrap(), request);
        }
    }
}
