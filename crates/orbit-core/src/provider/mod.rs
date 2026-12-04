//! Agent providers: the seam between the engine and agent runtimes.
//!
//! Each provider adapter owns one child process per thread session (Claude
//! Code) or per host (Codex `app-server`), translates the runtime's wire
//! protocol into normalized [`AgentEvent`]s, and accepts [`SessionInput`]s.
//! Adapters never touch storage or the UI; the engine turns their events into
//! timeline items.
//!
//! Channels are crossfire: the engine sends inputs on a bounded MPSC sender
//! per session, and every session reports on one shared MPSC sender tagged
//! with its thread id.

use std::path::{Path, PathBuf};

use orbit_proto::*;

pub mod acp;
pub mod claude;
pub mod codex;
pub mod jsonrpc;
pub mod oneshot;
pub mod opencode;
pub mod pi;
pub mod presets;
pub mod process;
pub mod registry;
pub mod updates;

/// Everything an adapter needs to start or resume a session.
#[derive(Clone, Debug)]
pub struct SessionSpec {
    pub thread: ThreadId,
    /// Working directory: the thread's worktree, else the project root.
    pub cwd: PathBuf,
    pub config: ThreadConfig,
    /// The provider's session id to resume, if the thread has one.
    pub resume: Option<String>,
    /// Resume at this provider message id (rollback / edit-and-resend).
    pub resume_at: Option<String>,
    /// Explicit binary path from settings; `None` resolves from PATH and the
    /// known install locations. A bare name is looked up on PATH.
    pub binary: Option<PathBuf>,
    /// The instance's launch arguments (an ACP agent's command line after
    /// the binary; extra flags for the other runtimes).
    pub args: Vec<String>,
    /// Extra environment variables (worktree ports, user overrides).
    pub env: Vec<(String, String)>,
    /// Extra directories the agent may read (attachments directory).
    pub extra_dirs: Vec<PathBuf>,
    /// Requests matching it are always raised for a person, never approved
    /// by the adapter on the access level's behalf (see `engine::guard`).
    pub guard: GuardSettings,
    /// MCP servers for this session only (the Orbit tools of a team
    /// member), added to the agent's own through its launch flags or
    /// session parameters; the user's agent configuration is never touched.
    pub mcp: Vec<McpServer>,
    /// Plugin hooks that may veto a tool call before it runs
    /// (`agent.tool.before`); adapters that see calls before they run ask
    /// it, whatever the access level.
    pub tool_policy: ToolPolicy,
    /// Models Orbit adds to the agent's own list (the instance's custom
    /// models, with the options the user gave them), so an adapter can
    /// send their options although the agent doesn't list them.
    pub models: Vec<ModelInfo>,
    /// Skills (by name) the user switched off for this session's project:
    /// adapters whose runtime can hide a skill pass them on (Claude Code's
    /// `skillOverrides`, Codex's `skills.config`).
    pub disabled_skills: Vec<String>,
}

type ToolCheck = dyn Fn(&RequestKind) -> Option<String> + Send + Sync;

/// A veto on tool calls: answers why a call must not run, or `None`.
#[derive(Clone, Default)]
pub struct ToolPolicy {
    check: Option<std::sync::Arc<ToolCheck>>,
    every_tool: bool,
}

impl ToolPolicy {
    /// `every_tool`: something listens now, so adapters that must register
    /// interest up front (Claude Code's `PreToolUse` hook) do so for every
    /// tool. The check itself is asked whenever an adapter sees a call.
    pub fn new(check: impl Fn(&RequestKind) -> Option<String> + Send + Sync + 'static, every_tool: bool) -> Self {
        Self { check: Some(std::sync::Arc::new(check)), every_tool }
    }

    pub fn every_tool(&self) -> bool {
        self.every_tool
    }

    /// Why `kind` must not run, if it must not.
    pub fn check(&self, kind: &RequestKind) -> Option<String> {
        self.check.as_ref().and_then(|f| f(kind))
    }
}

impl std::fmt::Debug for ToolPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolPolicy").field("check", &self.check.is_some()).field("every_tool", &self.every_tool).finish()
    }
}

/// An MCP server to give one session: a program the agent starts (stdio),
/// or a server it reaches over HTTP (`url`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct McpServer {
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Set for an HTTP server; `command`, `args` and `env` are then unused.
    pub url: Option<String>,
    /// An HTTP server's request headers.
    pub headers: Vec<(String, String)>,
    /// For Claude Code, which takes the configuration as a file: where it
    /// was written.
    pub config_file: Option<PathBuf>,
}

fn json_map(items: &[(String, String)], pairs: bool) -> String {
    let items: Vec<String> = items
        .iter()
        .map(|(k, v)| {
            if pairs {
                format!("{{\"name\":{},\"value\":{}}}", json_str(k), json_str(v))
            } else {
                format!("{}:{}", json_str(k), json_str(v))
            }
        })
        .collect();
    if pairs { format!("[{}]", items.join(",")) } else { format!("{{{}}}", items.join(",")) }
}

impl McpServer {
    fn json_args(&self) -> String {
        let args: Vec<String> = self.args.iter().map(|a| json_str(a)).collect();
        format!("[{}]", args.join(","))
    }

    /// `{"mcpServers": {...}}`, as Claude Code's `--mcp-config` reads it.
    pub fn claude_config(servers: &[McpServer]) -> String {
        let entries: Vec<String> = servers
            .iter()
            .map(|s| match &s.url {
                Some(url) => format!(
                    "{}:{{\"type\":\"http\",\"url\":{},\"headers\":{}}}",
                    json_str(&s.name),
                    json_str(url),
                    json_map(&s.headers, false)
                ),
                None => format!(
                    "{}:{{\"type\":\"stdio\",\"command\":{},\"args\":{},\"env\":{}}}",
                    json_str(&s.name),
                    json_str(&s.command.display().to_string()),
                    s.json_args(),
                    json_map(&s.env, false)
                ),
            })
            .collect();
        format!("{{\"mcpServers\":{{{}}}}}", entries.join(","))
    }

    /// ACP's `mcpServers` session parameter.
    pub fn acp_params(servers: &[McpServer]) -> String {
        let entries: Vec<String> = servers
            .iter()
            .map(|s| match &s.url {
                Some(url) => format!(
                    "{{\"type\":\"http\",\"name\":{},\"url\":{},\"headers\":{}}}",
                    json_str(&s.name),
                    json_str(url),
                    json_map(&s.headers, true)
                ),
                None => format!(
                    "{{\"name\":{},\"command\":{},\"args\":{},\"env\":{}}}",
                    json_str(&s.name),
                    json_str(&s.command.display().to_string()),
                    s.json_args(),
                    json_map(&s.env, true)
                ),
            })
            .collect();
        format!("[{}]", entries.join(","))
    }

    /// Codex `-c` overrides that add the servers to its configuration.
    pub fn codex_overrides(servers: &[McpServer]) -> Vec<String> {
        let mut out = Vec::new();
        let table = |items: &[(String, String)]| {
            let items: Vec<String> = items.iter().map(|(k, v)| format!("{}={}", toml_key(k), toml_str(v))).collect();
            format!("{{{}}}", items.join(","))
        };
        for s in servers {
            let key = format!("mcp_servers.{}", s.name);
            if let Some(url) = &s.url {
                out.extend(["-c".to_owned(), format!("{key}.url={}", toml_str(url))]);
                if !s.headers.is_empty() {
                    out.extend(["-c".to_owned(), format!("{key}.http_headers={}", table(&s.headers))]);
                }
                continue;
            }
            out.extend(["-c".to_owned(), format!("{key}.command={}", toml_str(&s.command.display().to_string()))]);
            let args: Vec<String> = s.args.iter().map(|a| toml_str(a)).collect();
            out.extend(["-c".to_owned(), format!("{key}.args=[{}]", args.join(","))]);
            if !s.env.is_empty() {
                out.extend(["-c".to_owned(), format!("{key}.env={}", table(&s.env))]);
            }
        }
        out
    }

    /// OpenCode's inline configuration (`OPENCODE_CONFIG_CONTENT`).
    pub fn opencode_config(servers: &[McpServer]) -> String {
        let entries: Vec<String> = servers
            .iter()
            .map(|s| match &s.url {
                Some(url) => format!(
                    "{}:{{\"type\":\"remote\",\"url\":{},\"headers\":{},\"enabled\":true}}",
                    json_str(&s.name),
                    json_str(url),
                    json_map(&s.headers, false)
                ),
                None => {
                    let mut command = vec![json_str(&s.command.display().to_string())];
                    command.extend(s.args.iter().map(|a| json_str(a)));
                    format!(
                        "{}:{{\"type\":\"local\",\"command\":[{}],\"environment\":{},\"enabled\":true}}",
                        json_str(&s.name),
                        command.join(","),
                        json_map(&s.env, false)
                    )
                }
            })
            .collect();
        format!("{{\"mcp\":{{{}}}}}", entries.join(","))
    }
}

/// Claude Code's `"skillOverrides"` settings entry that switches `skills`
/// off; `None` when there are none.
pub fn claude_skill_overrides(skills: &[String]) -> Option<String> {
    if skills.is_empty() {
        return None;
    }
    let entries: Vec<String> = skills.iter().map(|s| format!("{}:\"off\"", json_str(s))).collect();
    Some(format!("\"skillOverrides\":{{{}}}", entries.join(",")))
}

/// Codex `-c` overrides that switch `skills` off (its `skills.config`
/// rules, read beside the user's `config.toml`).
pub fn codex_skill_overrides(skills: &[String]) -> Vec<String> {
    if skills.is_empty() {
        return Vec::new();
    }
    let rules: Vec<String> = skills.iter().map(|s| format!("{{name={},enabled=false}}", toml_str(s))).collect();
    vec!["-c".to_owned(), format!("skills.config=[{}]", rules.join(","))]
}

/// A TOML key: bare when it can be, else quoted.
fn toml_key(k: &str) -> String {
    if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') { k.to_owned() } else { toml_str(k) }
}

/// A JSON string literal.
fn json_str(s: &str) -> String {
    sonic_rs::to_string(s).unwrap_or_else(|_| "\"\"".to_owned())
}

/// A TOML basic string (the same escapes as JSON for what paths hold).
fn toml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod mcp_tests {
    use super::*;
    use sonic_rs::JsonValueTrait;

    fn server() -> McpServer {
        McpServer {
            name: "orbit".into(),
            command: PathBuf::from(r"C:\Program Files\Orbit\orbit.exe"),
            args: vec!["mcp".into()],
            env: vec![("ORBIT_THREAD".into(), "thr_1".into())],
            ..Default::default()
        }
    }

    #[test]
    fn every_runtime_gets_well_formed_config() {
        let s = [server()];
        let claude: sonic_rs::Value = sonic_rs::from_str(&McpServer::claude_config(&s)).unwrap();
        assert_eq!(claude["mcpServers"]["orbit"]["command"].as_str(), Some(r"C:\Program Files\Orbit\orbit.exe"));
        assert_eq!(claude["mcpServers"]["orbit"]["env"]["ORBIT_THREAD"].as_str(), Some("thr_1"));
        let acp: sonic_rs::Value = sonic_rs::from_str(&McpServer::acp_params(&s)).unwrap();
        assert_eq!(acp[0]["env"][0]["value"].as_str(), Some("thr_1"));
        let opencode: sonic_rs::Value = sonic_rs::from_str(&McpServer::opencode_config(&s)).unwrap();
        assert_eq!(opencode["mcp"]["orbit"]["command"][1].as_str(), Some("mcp"));
        let codex = McpServer::codex_overrides(&s);
        assert_eq!(codex[1], r#"mcp_servers.orbit.command="C:\\Program Files\\Orbit\\orbit.exe""#);
        assert_eq!(codex[3], r#"mcp_servers.orbit.args=["mcp"]"#);
        assert_eq!(codex[5], r#"mcp_servers.orbit.env={ORBIT_THREAD="thr_1"}"#);
    }

    #[test]
    fn skills_are_switched_off_per_runtime() {
        assert_eq!(claude_skill_overrides(&[]), None);
        let claude = claude_skill_overrides(&["deploy".into(), "re\"view".into()]).unwrap();
        let parsed: sonic_rs::Value = sonic_rs::from_str(&format!("{{{claude}}}")).unwrap();
        assert_eq!(parsed["skillOverrides"]["deploy"].as_str(), Some("off"));
        assert_eq!(parsed["skillOverrides"]["re\"view"].as_str(), Some("off"));
        assert_eq!(codex_skill_overrides(&["deploy".into()]), ["-c", r#"skills.config=[{name="deploy",enabled=false}]"#]);
    }

    #[test]
    fn http_servers_reach_every_runtime_with_their_headers() {
        let s = [McpServer {
            name: "linear".into(),
            url: Some("https://mcp.linear.app/mcp".into()),
            headers: vec![("Authorization".into(), "Bearer t0k".into())],
            ..Default::default()
        }];
        let claude: sonic_rs::Value = sonic_rs::from_str(&McpServer::claude_config(&s)).unwrap();
        assert_eq!(claude["mcpServers"]["linear"]["type"].as_str(), Some("http"));
        assert_eq!(claude["mcpServers"]["linear"]["headers"]["Authorization"].as_str(), Some("Bearer t0k"));
        let acp: sonic_rs::Value = sonic_rs::from_str(&McpServer::acp_params(&s)).unwrap();
        assert_eq!(acp[0]["url"].as_str(), Some("https://mcp.linear.app/mcp"));
        assert_eq!(acp[0]["headers"][0]["name"].as_str(), Some("Authorization"));
        let opencode: sonic_rs::Value = sonic_rs::from_str(&McpServer::opencode_config(&s)).unwrap();
        assert_eq!(opencode["mcp"]["linear"]["type"].as_str(), Some("remote"));
        let codex = McpServer::codex_overrides(&s);
        assert_eq!(codex[1], r#"mcp_servers.linear.url="https://mcp.linear.app/mcp""#);
        assert_eq!(codex[3], r#"mcp_servers.linear.http_headers={Authorization="Bearer t0k"}"#);
    }
}

/// An attachment ready to send: its record and the blob's path on disk.
#[derive(Clone, Debug)]
pub struct PromptAttachment {
    pub attachment: Attachment,
    pub path: PathBuf,
}

/// Engine → adapter.
#[derive(Clone, Debug)]
pub enum SessionInput {
    /// Start a turn, or steer the running one when `steer` is set. `uuid`
    /// identifies the prompt so its acknowledgement can be matched.
    Prompt { uuid: String, text: String, attachments: Vec<PromptAttachment>, steer: bool },
    /// Stop the current turn without killing background work when the
    /// runtime allows it.
    Interrupt,
    /// Stop one subagent or background command, by its tool call id,
    /// leaving the turn and other work going. Runtimes that can't ignore
    /// it (the engine doesn't send it to them).
    StopTask { call_id: String },
    /// The user's answer to [`AgentEvent::Request`].
    Resolve { provider_ref: String, decision: Decision },
    /// Apply a new model, options, mode or access level, live if the runtime
    /// supports it and by restarting with resume otherwise.
    Configure(ThreadConfig),
    /// End the session and its process tree.
    Shutdown,
    /// A step of signing in to an MCP server the session reported with
    /// [`AgentEvent::McpSignIn`]. Runtimes that sign in on their own
    /// ignore it (the engine doesn't send it to them).
    McpSignIn { server: String, step: McpSignInStep },
}

/// What an adapter learned about an MCP server's sign-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpUpdate {
    /// The server needs a sign-in before the agent can use it.
    Needed,
    /// The sign-in page to open.
    Open { url: String },
    /// The sign-in failed (interface copy).
    Failed { message: String },
    /// The sign-in the user went through succeeded.
    SignedIn,
    /// The server is connected (signed in elsewhere, or no longer asks).
    Connected,
}

/// The kind of a streamed content block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Text,
    Reasoning,
    /// A tool call's input JSON as it streams; `block` is the call id.
    ToolInput,
}

/// How a turn ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    Interrupted,
    Failed { message: String },
    /// Quota exhausted; `resets_ms` is the Unix time it resets, 0 if unknown.
    RateLimited { resets_ms: u64 },
}

/// Adapter → engine. One stream per session, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    /// The process is up and the runtime reported its session.
    Ready { session_id: String, model: Option<String> },
    /// Models, option descriptors, modes, slash commands and account, as the
    /// runtime reports them. May arrive more than once.
    Catalog(ProviderInfo),
    /// A turn started. `prompt` is the uuid of the prompt that started it,
    /// `None` for turns the runtime started by itself (background wake-ups).
    TurnStarted { prompt: Option<String> },
    /// A steer or queued prompt was accepted into the running turn.
    PromptAccepted { uuid: String },
    /// Streamed text for block `block` (stable within a turn).
    Delta { block: String, kind: BlockKind, text: String },
    /// Final content of a block; replaces whatever was streamed.
    BlockDone { block: String, kind: BlockKind, text: String },
    /// A tool call began. Sent again with the same `call_id` once its input
    /// is complete (title, input and files filled in); the later one replaces
    /// the earlier.
    ToolStarted(ToolCall),
    /// Streamed tool output (long-running commands).
    ToolOutput { call_id: String, text: String },
    ToolFinished { call_id: String, output: String, is_error: bool, exit_code: Option<i32>, files: Vec<FileChange> },
    /// The call returned at once but its work goes on in the background (a
    /// background subagent). It stays running past the end of its turn
    /// until [`Self::ToolFinished`] or [`Self::ToolStopped`] arrives for it,
    /// or the session exits.
    ToolBackgrounded { call_id: String },
    /// A background call was stopped before it finished.
    ToolStopped { call_id: String },
    /// The agent's todo list or plan steps.
    Plan(Vec<PlanStep>),
    /// The agent needs the user. Answer with [`SessionInput::Resolve`].
    /// `choices` are the answers the provider offers of its own (empty when
    /// it offers none); see [`AgentRequest::choices`].
    Request { provider_ref: String, kind: RequestKind, choices: Vec<RequestChoice> },
    /// The runtime withdrew a request (it was cancelled or timed out).
    RequestWithdrawn { provider_ref: String },
    /// Running usage of the current turn (context fill updates as it streams).
    Usage(Usage),
    /// Account quota state; `utilization` is 0.0–1.0 of the current window.
    Quota { window: String, utilization: Option<f32>, resets_ms: u64, rejected: bool },
    Notice { level: NoticeLevel, text: String },
    /// An MCP server's sign-in changed (see [`McpUpdate`]).
    McpSignIn { server: String, update: McpUpdate },
    /// The runtime started (`true`) or finished (`false`) compacting the
    /// conversation to free context; the thread shows "Compacting…" until
    /// it is done or the turn ends.
    Compacting(bool),
    /// The provider message id at the end of this turn: the rollback cursor.
    Checkpoint { provider_message: String },
    TurnFinished { outcome: TurnOutcome, usage: Usage, duration_ms: u64 },
    TitleChanged(String),
    /// The session's process exited. `error` explains an unexpected exit.
    Exited { error: Option<String> },
    /// The runtime compacted the conversation: the context's size before
    /// and after in tokens (0 when not reported), and whether it did so on
    /// its own. Becomes a [`Lifecycle::Compacted`] row.
    Compacted { before: u64, after: u64, auto: bool },
    /// The request `provider_ref` raised just before comes from the
    /// subagent the task call `task` started (Claude Code's subagents ask
    /// through their parent): the parent's request card names it.
    RequestFrom { provider_ref: String, task: String },
    /// The goal the agent works toward across turns (`/goal`) changed;
    /// `None`: there is none now. Shown above the composer.
    Goal(Option<Goal>),
}

/// The engine's handle on one running session.
pub struct SessionHandle {
    pub input: crossfire::MTx<crossfire::mpsc::Array<SessionInput>>,
}

impl SessionHandle {
    /// Sends without blocking the engine; a full or closed channel means the
    /// session is gone and the engine will receive [`AgentEvent::Exited`].
    pub fn send(&self, input: SessionInput) -> bool {
        use crossfire::BlockingTxTrait;
        self.input.try_send(input).is_ok()
    }
}

/// Events from every session, tagged with their thread.
pub type EventSender = crossfire::MTx<crossfire::mpsc::List<(ThreadId, AgentEvent)>>;

/// Starts a session for `spec` on the runtime `kind`. Must be called inside
/// the engine's Tokio runtime.
pub fn start(kind: ProviderKind, spec: SessionSpec, events: EventSender) -> SessionHandle {
    match kind {
        ProviderKind::Claude => claude::start(spec, events),
        ProviderKind::Codex => codex::start(spec, events),
        ProviderKind::Acp => acp::start(spec, events),
        ProviderKind::OpenCode => opencode::start(spec, events),
        ProviderKind::Pi => pi::start(spec, events),
    }
}

/// Where a message that an agent's program can't be found shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shown {
    /// The agent's check ([`ProviderInfo::message`]): its card in Settings ›
    /// Agents and the composer's banner already say it is missing, and each
    /// offers the place to set its path.
    Check,
    /// Anywhere else (a thread's error, a failed command): it says what is
    /// missing and where to fix it.
    Error,
}

/// What to say when `name`'s program can't be found. `install` says how to
/// get it ("Install it with npm install -g …"); `binary` is the path the
/// user set, if any. Plain text: no surface that shows it reads Markdown.
pub(crate) fn not_found(name: &str, install: &str, binary: Option<&Path>, shown: Shown) -> String {
    match (binary, shown) {
        (Some(path), Shown::Check) => format!("Nothing runs at {}. Check its path.", path.display()),
        (Some(path), Shown::Error) => {
            format!("{name} wasn’t found at {}. Check its path in Settings › Agents.", path.display())
        }
        (None, Shown::Check) => format!("{install}, or set its path."),
        (None, Shown::Error) => format!("{name} isn’t installed. {install}, or set its path in Settings › Agents."),
    }
}

/// How a runtime compacts its conversation when the user asks (`/compact`
/// in the composer). The engine sends the command as the user typed it, as
/// any prompt; what happens to it is the adapter's business.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compaction {
    /// It has no way to (Pi), or it takes `/compact` as plain text.
    Unsupported,
    /// The agent reads the command itself, and text after it says what to
    /// keep: Claude Code, and ACP agents that list `compact`.
    Typed,
    /// The adapter turns the command into the runtime's own call (Codex's
    /// `thread/compact/start`, OpenCode's `summarize`), which takes no
    /// instructions.
    Call,
}

/// How an instance of `kind` that lists `commands` compacts.
pub fn compaction(kind: ProviderKind, commands: &[SlashCommand]) -> Compaction {
    match kind {
        ProviderKind::Claude => Compaction::Typed,
        ProviderKind::Acp if commands.iter().any(|c| c.name.eq_ignore_ascii_case("compact")) => Compaction::Typed,
        ProviderKind::Codex | ProviderKind::OpenCode => Compaction::Call,
        ProviderKind::Acp | ProviderKind::Pi => Compaction::Unsupported,
    }
}

/// For adapters whose runtime compacts through a call: whether a prompt is
/// the `/compact` command, and the text after it (which that call can't
/// take). A prompt with attachments is a message, not the command.
pub fn compact_command<'a>(text: &'a str, attachments: &[PromptAttachment]) -> Option<&'a str> {
    if !attachments.is_empty() {
        return None;
    }
    let rest = text.trim_start().strip_prefix("/compact")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// The notice for instructions after `/compact` that the runtime's call
/// can't take.
pub(crate) fn compact_instructions_dropped(agent: &str) -> String {
    format!("{agent} compacts without instructions, so the text after /compact wasn’t used.")
}

#[cfg(test)]
mod not_found_tests {
    use super::*;

    #[test]
    fn a_missing_agent_says_how_to_fix_it_in_plain_words_for_where_it_shows() {
        let install = "Install it with npm install -g @openai/codex";
        // Its card and banner already say it's missing.
        assert_eq!(
            not_found("Codex", install, None, Shown::Check),
            "Install it with npm install -g @openai/codex, or set its path."
        );
        assert_eq!(not_found("Codex", install, Some(Path::new("/opt/codex")), Shown::Check), "Nothing runs at /opt/codex. Check its path.");
        // Anywhere else it names the agent and the place.
        assert_eq!(
            not_found("Codex", install, None, Shown::Error),
            "Codex isn’t installed. Install it with npm install -g @openai/codex, or set its path in Settings › Agents."
        );
        assert_eq!(
            not_found("Codex", install, Some(Path::new("/opt/codex")), Shown::Error),
            "Codex wasn’t found at /opt/codex. Check its path in Settings › Agents."
        );
        // Each agent's own words are plain text too.
        let checks = [
            claude::not_found(None, Shown::Check),
            codex::not_found_message(None, Shown::Check),
            pi::not_found(None, Shown::Check),
            opencode::not_found(None, Shown::Check),
            acp::not_found(Some(Path::new("gemini")), Shown::Check),
            acp::not_found(None, Shown::Error),
        ];
        for message in checks {
            assert!(!message.contains('`') && !message.contains("in Settings."), "{message}");
        }
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    #[test]
    fn only_the_command_itself_compacts() {
        assert_eq!(compact_command("/compact", &[]), Some(""));
        assert_eq!(compact_command("  /compact  keep the tests \n", &[]), Some("keep the tests"));
        assert_eq!(compact_command("/compactify", &[]), None);
        assert_eq!(compact_command("please /compact", &[]), None);
        let attachment = Attachment { name: "a.png".into(), mime: "image/png".into(), hash: String::new(), size: 1 };
        let file = PromptAttachment { attachment, path: PathBuf::from("/tmp/a.png") };
        assert_eq!(compact_command("/compact", &[file]), None, "a message with a file is a message");
    }

    #[test]
    fn every_runtime_but_pi_compacts_one_way_or_another() {
        let listed = [SlashCommand { name: "compact".into(), description: String::new(), argument_hint: String::new() }];
        assert_eq!(compaction(ProviderKind::Claude, &[]), Compaction::Typed);
        assert_eq!(compaction(ProviderKind::Acp, &listed), Compaction::Typed);
        assert_eq!(compaction(ProviderKind::Acp, &[]), Compaction::Unsupported);
        assert_eq!(compaction(ProviderKind::Codex, &[]), Compaction::Call);
        assert_eq!(compaction(ProviderKind::OpenCode, &listed), Compaction::Call);
        assert_eq!(compaction(ProviderKind::Pi, &listed), Compaction::Unsupported);
    }
}

/// How to start one provider instance: what [`probe`] and a session need,
/// resolved from the settings (see `engine::sessions`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub kind: ProviderKind,
    /// Instance id and display name, copied into the probe's result.
    pub instance: String,
    pub name: String,
    pub binary: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl Launch {
    /// The built-in instance of `kind` with an explicit binary and
    /// environment (tests, tools).
    pub fn builtin(kind: ProviderKind, binary: Option<PathBuf>, env: Vec<(String, String)>) -> Self {
        Self { kind, instance: kind.id().to_owned(), name: kind.label().to_owned(), binary, args: Vec::new(), env }
    }

    /// The launch of `instance` under its runtime's settings.
    pub fn of(instance: &ProviderInstance, runtime: &ProviderSettings) -> Self {
        let (binary, env) = instance.launch(runtime);
        Self {
            kind: instance.kind,
            instance: instance.id.clone(),
            name: instance.display_name().to_owned(),
            binary: binary.map(PathBuf::from),
            args: instance.args.clone(),
            env,
        }
    }
}

/// Detects whether an instance's runtime is installed and signed in, and
/// reads its models, options, modes and slash commands. Cheap enough to run
/// at startup and on demand; never blocks longer than its own timeout, and
/// returns at once when the binary is missing.
pub async fn probe(launch: Launch) -> ProviderInfo {
    let Launch { kind, instance, name, binary, args, env } = launch;
    let mut info = match kind {
        ProviderKind::Claude => claude::probe(binary, env).await,
        ProviderKind::Codex => codex::probe(binary, env).await,
        ProviderKind::Acp => acp::probe(binary, &args, &env).await,
        ProviderKind::OpenCode => opencode::probe(binary, &env).await,
        ProviderKind::Pi => pi::probe(binary, &args, &env).await,
    };
    info.kind = kind;
    info.instance = instance;
    info.name = name;
    info
}
