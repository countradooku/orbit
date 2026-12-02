//! User settings.
//!
//! One record, owned by the engine and persisted in its meta log, so a client
//! that connects to a remote host sees (and edits) that host's settings,
//! including the purely visual ones: the same theme, zoom and submit key on
//! every machine that drives the host.
//!
//! Every section has a `Default` that is a sensible first-run value, and
//! [`Settings::sanitized`] is the single place that enforces invariants the
//! interface also promises (a new thread never defaults to full access, sizes
//! stay in a usable range). The engine sanitizes every update it accepts.
//!
//! [`RemoteSettings`] is the exception: which host to connect to has to be
//! known before any engine is reachable, so the client keeps it in its own
//! file and it never travels in [`Settings`].

use bitcode::{Decode, Encode};

use crate::model::{Access, ProviderKind};

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Settings {
    pub general: GeneralSettings,
    pub appearance: AppearanceSettings,
    pub composer: ComposerSettings,
    pub agents: AgentSettings,
    pub workspace: WorkspaceSettings,
    pub review: ReviewSettings,
    pub notifications: NotificationSettings,
    pub advanced: AdvancedSettings,
    /// Schema 6.
    pub sessions: SessionSettings,
    /// Schema 6.
    pub maintenance: MaintenanceSettings,
    /// How replies, math and the effort are shown. Schema 7.
    pub chat: ChatSettings,
    /// How often the engine looks for news in the background. Schema 7.
    pub activity: ActivityProfile,
    /// Logs and preview artifacts the engine removes by age. Schema 7.
    pub storage: StorageCleanup,
    /// What a new project or clone starts with. Schema 7.
    pub new_projects: NewProjectDefaults,
    /// Experimental features, off until switched on. Schema 7.
    pub labs: LabsSettings,
    /// How long the usage ledger keeps turns, and models it leaves out of
    /// the Usage page. Schema 7.
    pub usage_history: UsageHistory,
}

impl Settings {
    /// The settings with every invariant enforced. Idempotent.
    pub fn sanitized(mut self) -> Self {
        let a = &mut self.appearance;
        a.ui_scale = a.ui_scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
        a.code_font_size = a.code_font_size.clamp(CODE_FONT_MIN, CODE_FONT_MAX);
        if a.terminal_font_size != 0 {
            a.terminal_font_size = a.terminal_font_size.clamp(CODE_FONT_MIN, CODE_FONT_MAX);
        }
        trim(&mut a.light_theme);
        trim(&mut a.dark_theme);

        let agents = &mut self.agents;
        agents.default_access = agents.default_access.for_new_thread();
        let mut providers: Vec<ProviderSettings> = Vec::with_capacity(ProviderKind::ALL.len());
        for kind in ProviderKind::ALL {
            let mut p = agents.providers.iter().find(|p| p.kind == kind).cloned().unwrap_or_else(|| ProviderSettings::new(kind));
            trim(&mut p.binary);
            p.env.retain(|v| is_env_name(&v.name));
            for var in &mut p.env {
                trim(&mut var.name);
            }
            // The last definition of a name wins, as in a shell.
            let mut seen = Vec::new();
            for ix in (0..p.env.len()).rev() {
                if seen.contains(&p.env[ix].name) {
                    p.env.remove(ix);
                } else {
                    seen.push(p.env[ix].name.clone());
                }
            }
            if !p.is_default() {
                providers.push(p);
            }
        }
        agents.providers = providers;
        let mut seen: Vec<String> = Vec::new();
        agents.instances.retain_mut(|i| {
            trim(&mut i.id);
            trim(&mut i.name);
            trim(&mut i.binary);
            trim(&mut i.config_dir);
            i.args.retain(|a| !a.trim().is_empty());
            i.env.retain(|v| is_env_name(&v.name));
            let builtin = ProviderKind::ALL.into_iter().find(|k| k.id() == i.id);
            // A built-in instance is configured only to switch it off: its
            // program and environment are its runtime's settings.
            if let (Some(kind), false) = (builtin, i.enabled) {
                *i = ProviderInstance { id: kind.id().to_owned(), kind, enabled: false, ..Default::default() };
            }
            let keep = is_instance_id(&i.id) && (builtin.is_none() || !i.enabled) && !seen.contains(&i.id);
            seen.push(i.id.clone());
            keep
        });

        trim(&mut self.workspace.worktree_root);
        trim(&mut self.new_projects.base_dir);
        let hidden = &mut self.usage_history.hidden_models;
        hidden.iter_mut().for_each(trim);
        hidden.retain(|m| !m.is_empty());
        let mut seen: Vec<String> = Vec::new();
        hidden.retain(|m| {
            let key = m.to_lowercase();
            let fresh = !seen.contains(&key);
            seen.push(key);
            fresh
        });
        trim(&mut self.advanced.git_binary);
        trim(&mut self.advanced.gh_binary);
        self
    }

    /// The settings for one provider (defaults when none are stored).
    pub fn provider(&self, kind: ProviderKind) -> ProviderSettings {
        self.agents.providers.iter().find(|p| p.kind == kind).cloned().unwrap_or_else(|| ProviderSettings::new(kind))
    }

    /// Mutable settings for one provider, created on first use.
    pub fn provider_mut(&mut self, kind: ProviderKind) -> &mut ProviderSettings {
        let providers = &mut self.agents.providers;
        let ix = match providers.iter().position(|p| p.kind == kind) {
            Some(ix) => ix,
            None => {
                providers.push(ProviderSettings::new(kind));
                providers.len() - 1
            }
        };
        &mut providers[ix]
    }
}

fn trim(s: &mut String) {
    let trimmed = s.trim();
    if trimmed.len() != s.len() {
        *s = trimmed.to_owned();
    }
}

/// A portable environment variable name: a letter or `_`, then letters,
/// digits or `_`.
pub fn is_env_name(name: &str) -> bool {
    let name = name.trim();
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

// ── General ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct GeneralSettings {
    /// Ask before deleting a thread (its timeline, checkpoints and worktree).
    pub confirm_delete: bool,
    /// Ask before archiving a thread. Schema 7.
    pub confirm_archive: bool,
    /// Ask before unpinning a thread. Schema 7.
    pub confirm_unpin: bool,
    /// Ask before closing a terminal whose shell still runs.
    /// Schema 7.
    pub confirm_terminal_close: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self { confirm_delete: true, confirm_archive: false, confirm_unpin: false, confirm_terminal_close: true }
    }
}

// ── Appearance ───────────────────────────────────────────────────────────

pub const UI_SCALE_MIN: u16 = 75;
pub const UI_SCALE_MAX: u16 = 150;
pub const CODE_FONT_MIN: u16 = 10;
pub const CODE_FONT_MAX: u16 = 20;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AppearanceSettings {
    pub mode: ColorMode,
    /// Theme used in light mode; empty means Orbit Light.
    pub light_theme: String,
    /// Theme used in dark mode; empty means Orbit Dark.
    pub dark_theme: String,
    /// Interface zoom in percent. Scales the base font, so text, spacing,
    /// controls and icons grow together.
    pub ui_scale: u16,
    /// Code, diff and terminal-style text, in pixels at 100 % zoom.
    pub code_font_size: u16,
    pub chat_width: ChatWidth,
    pub motion: Motion,
    /// How times of day are written (timeline stamps, reset times).
    pub clock: ClockFormat,
    /// Terminal text in pixels at 100 % zoom; 0 follows
    /// [`Self::code_font_size`]. Schema 6.
    pub terminal_font_size: u16,
}

impl AppearanceSettings {
    /// The terminal's font size in pixels at 100 % zoom.
    pub fn terminal_font(&self) -> u16 {
        if self.terminal_font_size == 0 { self.code_font_size } else { self.terminal_font_size }
    }
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            mode: ColorMode::System,
            light_theme: String::new(),
            dark_theme: String::new(),
            ui_scale: 100,
            code_font_size: 13,
            chat_width: ChatWidth::Comfortable,
            motion: Motion::System,
            clock: ClockFormat::H24,
            terminal_font_size: 0,
        }
    }
}

/// A 24-hour clock (`14:05`) or a 12-hour one (`2:05 PM`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ClockFormat {
    #[default]
    H24,
    H12,
    /// What the interface language writes: 12-hour for English as written
    /// in the United States, Canada, Australia and India, 24-hour elsewhere.
    Locale,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ColorMode {
    #[default]
    System,
    Light,
    Dark,
}

/// Width of the reading column in threads, the inbox and home.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ChatWidth {
    Narrow,
    #[default]
    Comfortable,
    Wide,
    /// Use the whole main area.
    Full,
}

impl ChatWidth {
    pub const ALL: [ChatWidth; 4] = [ChatWidth::Narrow, ChatWidth::Comfortable, ChatWidth::Wide, ChatWidth::Full];

    /// Column width in rem; `None` for the full width.
    pub fn rems(self) -> Option<f32> {
        match self {
            ChatWidth::Narrow => Some(44.),
            ChatWidth::Comfortable => Some(52.),
            ChatWidth::Wide => Some(66.),
            ChatWidth::Full => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Motion {
    /// Follow the operating system's reduced-motion setting.
    #[default]
    System,
    Reduce,
    Allow,
}

// ── Composer ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ComposerSettings {
    pub submit: SubmitKey,
    /// What sending does while a turn runs; the alternate key does the other.
    pub follow_up: FollowUp,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum SubmitKey {
    /// Enter sends, Shift+Enter inserts a new line.
    #[default]
    Enter,
    /// Enter inserts a new line, Ctrl+Enter (Cmd+Enter on macOS) sends.
    ModEnter,
    /// Enter sends a one-line message; once the message has several lines,
    /// Enter inserts a new line and Ctrl+Enter (Cmd+Enter) sends.
    ModEnterMultiline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum FollowUp {
    /// Hold the message until the running turn ends.
    #[default]
    Queue,
    /// Inject the message into the running turn.
    Steer,
}

// ── Agents ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AgentSettings {
    /// Access level new threads start with. Never [`Access::Full`].
    pub default_access: Access,
    /// Per-provider overrides; a provider at its defaults is not stored.
    /// They apply to every instance of that runtime.
    pub providers: Vec<ProviderSettings>,
    /// Extra provider instances: more accounts of one runtime, ACP agents,
    /// and overrides of the built-in presets (matched by id).
    pub instances: Vec<ProviderInstance>,
    /// Name threads with a short generated title after their first turn
    /// (one cheap model call), instead of keeping the first line.
    pub generate_titles: bool,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self { default_access: Access::Ask, providers: Vec::new(), instances: Vec::new(), generate_titles: true }
    }
}

impl Access {
    /// The level a new thread may start with: full access is lowered to
    /// auto-edit, so it is always an explicit per-thread choice.
    pub fn for_new_thread(self) -> Access {
        match self {
            Access::Full => Access::AutoEdit,
            other => other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProviderSettings {
    pub kind: ProviderKind,
    /// Explicit path to the CLI; empty finds it on PATH and in the usual
    /// install locations.
    pub binary: String,
    /// Extra environment for the CLI (for example `CLAUDE_CONFIG_DIR`,
    /// `CODEX_HOME`, a proxy, or an API base URL).
    pub env: Vec<EnvVar>,
}

impl ProviderSettings {
    pub fn new(kind: ProviderKind) -> Self {
        Self { kind, binary: String::new(), env: Vec::new() }
    }

    pub fn is_default(&self) -> bool {
        self.binary.is_empty() && self.env.is_empty()
    }

    /// The environment as (name, value) pairs.
    pub fn env_pairs(&self) -> Vec<(String, String)> {
        self.env.iter().map(|v| (v.name.clone(), v.value.clone())).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct EnvVar {
    pub name: String,
    pub value: String,
}

impl EnvVar {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self { name: name.into(), value: value.into() }
    }
}

/// Parses `NAME=value` lines; blank lines, `#` comments and lines without a
/// valid name are skipped. The value keeps everything after the first `=`.
pub fn parse_env(text: &str) -> Vec<EnvVar> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (name, value) = line.split_once('=')?;
            let name = name.trim();
            is_env_name(name).then(|| EnvVar::new(name, value.trim_end_matches(['\r', '\n'])))
        })
        .collect()
}

/// The inverse of [`parse_env`].
pub fn format_env(env: &[EnvVar]) -> String {
    env.iter().map(|v| format!("{}={}", v.name, v.value)).collect::<Vec<_>>().join("\n")
}

/// A configured agent runtime besides the built-in one of each kind: a
/// second account of the same runtime ("Claude (work)" with its own
/// `CLAUDE_CONFIG_DIR`), or an ACP agent with its launch command.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProviderInstance {
    /// Unique slug (`claude-work`, `gemini`): letters, digits, `-` and `_`,
    /// starting with a letter. A built-in runtime's id
    /// ([`ProviderKind::id`]) names its built-in instance and is not used.
    pub id: String,
    pub kind: ProviderKind,
    /// Shown in the model picker; empty means the kind's label.
    pub name: String,
    pub enabled: bool,
    /// The executable: a path, or a name looked up on PATH. Empty uses the
    /// runtime's binary setting.
    pub binary: String,
    /// Arguments before Orbit's own (for an ACP agent, its whole command
    /// line after the binary, such as `--experimental-acp`).
    pub args: Vec<String>,
    /// Another configuration directory, exported as the runtime's
    /// [`ProviderKind::config_dir_env`]: this is how a second account works.
    pub config_dir: String,
    /// Extra environment, applied after the runtime's own settings.
    pub env: Vec<EnvVar>,
}

impl ProviderInstance {
    /// The built-in instance of `kind`.
    pub fn builtin(kind: ProviderKind) -> Self {
        Self { id: kind.id().to_owned(), kind, enabled: true, ..Default::default() }
    }

    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { self.kind.label() } else { &self.name }
    }

    /// The binary and environment a process of this instance gets, given
    /// its runtime's settings: the runtime's binary unless the instance has
    /// its own; the runtime's environment, then the configuration
    /// directory, then the instance's own variables.
    pub fn launch(&self, runtime: &ProviderSettings) -> (Option<String>, Vec<(String, String)>) {
        let binary = [&self.binary, &runtime.binary].into_iter().find(|b| !b.is_empty()).cloned();
        let mut env = runtime.env_pairs();
        if let (false, Some(var)) = (self.config_dir.is_empty(), self.kind.config_dir_env()) {
            env.push((var.to_owned(), expand_home(&self.config_dir)));
        }
        env.extend(self.env.iter().map(|v| (v.name.clone(), v.value.clone())));
        (binary, env)
    }

    /// Whether a session started on `other` can resume this instance's
    /// sessions: same runtime, same configuration and (for ACP) the same
    /// agent.
    pub fn shares_sessions_with(&self, other: &ProviderInstance) -> bool {
        self.kind == other.kind
            && self.config_dir == other.config_dir
            && (self.kind != ProviderKind::Acp || (self.binary == other.binary && self.args == other.args))
    }
}

/// Whether `id` is a usable instance slug.
pub fn is_instance_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= 64
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn expand_home(path: &str) -> String {
    match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(rest) => std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(|home| std::path::Path::new(&home).join(rest).display().to_string())
            .unwrap_or_else(|| path.to_owned()),
        None => path.to_owned(),
    }
}

// ── Workspace and git ────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WorkspaceSettings {
    /// Where new worktrees go (`<root>/<project>/<branch>`); empty means
    /// `<data folder>/worktrees`.
    pub worktree_root: String,
    /// New threads in a project start on their own worktree and branch.
    pub worktree_by_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ReviewSettings {
    /// Show diffs side by side instead of unified.
    pub split: bool,
    /// Open the review with every file collapsed to its header.
    pub collapse_files: bool,
    /// Wrap long lines instead of scrolling sideways.
    pub wrap: bool,
    /// Blue and orange instead of green and red.
    pub colorblind: bool,
    /// Leave test files out of the file list.
    pub hide_tests: bool,
}

// ── Notifications ────────────────────────────────────────────────────────

/// Operating-system notifications, posted while Orbit is in the background.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct NotificationSettings {
    /// An agent asks for approval or has a question.
    pub requests: bool,
    /// A turn finished with a result.
    pub finished: bool,
    /// A turn failed or hit a usage limit.
    pub failed: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self { requests: true, finished: true, failed: true }
    }
}

// ── Advanced ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AdvancedSettings {
    /// Explicit git binary; empty uses `git` from PATH.
    pub git_binary: String,
    /// Explicit GitHub CLI binary; empty uses `gh` from PATH.
    pub gh_binary: String,
    /// New untracked files larger than this (MB) are left out of turn
    /// checkpoints; 0 keeps every file.
    pub checkpoint_file_limit_mb: u32,
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self { git_binary: String::new(), gh_binary: String::new(), checkpoint_file_limit_mb: 50 }
    }
}

// ── Sessions ─────────────────────────────────────────────────────────────

/// How the engine treats agent processes between turns. Schema 6.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct SessionSettings {
    /// Stop an agent's process after this many idle minutes; the thread
    /// resumes its session on the next message. 0 never stops it. A thread
    /// with a running turn, an open request or a background subagent is
    /// never idle.
    pub idle_minutes: u16,
    /// Keep the computer from sleeping while any agent works.
    pub keep_awake: bool,
    /// Continue turns that a restart or update of Orbit cut off, when the
    /// turn was active within the last hour; the thread's queue then sends
    /// after the continued turn. Off, or for an older turn, nothing is
    /// continued and the queue waits for Resume.
    pub resume_after_restart: bool,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self { idle_minutes: 15, keep_awake: true, resume_after_restart: true }
    }
}

// ── Maintenance ──────────────────────────────────────────────────────────

/// Storage the engine reclaims by itself. Schema 6.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct MaintenanceSettings {
    /// Prune the turn checkpoints of threads settled or archived at least
    /// this many days ago. 0 never prunes.
    pub prune_checkpoints_days: u16,
    /// Newest checkpoints a pruned thread keeps, besides its baseline (so
    /// the whole-thread diff still works).
    pub keep_checkpoints: u16,
    pub worktrees: WorktreeCleanup,
}

impl Default for MaintenanceSettings {
    fn default() -> Self {
        Self { prune_checkpoints_days: 30, keep_checkpoints: 2, worktrees: WorktreeCleanup::default() }
    }
}

/// When a thread's worktree is removed without being asked. Every policy
/// spares a worktree with uncommitted changes unless it says otherwise,
/// and never touches a worktree another live thread uses.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WorktreeCleanup {
    /// Remove worktrees of threads with no activity for this many days.
    /// 0 never does.
    pub inactive_days: u16,
    /// Remove a thread's worktree when the thread is settled.
    pub after_settle: bool,
    /// Remove a thread's worktree once its branch is merged.
    pub after_merge: bool,
    /// Remove worktrees of settled threads that hold no changes of their
    /// own (nothing committed or uncommitted beyond the base).
    pub unchanged_settled: bool,
    /// Remove a thread's worktree when the thread is archived or deleted.
    pub with_thread: bool,
}

impl Default for WorktreeCleanup {
    fn default() -> Self {
        Self { inactive_days: 0, after_settle: false, after_merge: true, unchanged_settled: true, with_thread: true }
    }
}

// ── Chat ─────────────────────────────────────────────────────────────────

/// How replies, math and the reasoning effort are shown. Schema 7.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ChatSettings {
    pub streaming: StreamingMode,
    /// Render `$…$` and `$$…$$` in replies as math.
    pub math: bool,
    pub effort: EffortDisplay,
    /// The width of the preview browser beside a thread.
    pub preview_width: PreviewWidth,
    /// How the window marks which host it shows.
    pub host_mark: HostMark,
}

/// When a reply's text appears while the agent writes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum StreamingMode {
    /// Word by word, as it arrives.
    #[default]
    Live,
    /// A paragraph or code block once it is complete.
    Paragraph,
    /// The whole reply once the turn ends.
    Turn,
}

impl StreamingMode {
    pub const ALL: [StreamingMode; 3] = [StreamingMode::Live, StreamingMode::Paragraph, StreamingMode::Turn];

    /// The part of `text`, a reply still being written, to show: all of it
    /// live, up to the last finished paragraph or code block, or nothing
    /// until the turn ends.
    pub fn visible(self, text: &str) -> &str {
        match self {
            StreamingMode::Live => text,
            StreamingMode::Turn => "",
            StreamingMode::Paragraph => &text[..finished_blocks(text)],
        }
    }
}

/// The length of the prefix of `text` made of finished blocks: paragraphs
/// followed by a blank line, and closed code fences.
fn finished_blocks(text: &str) -> usize {
    let (mut end, mut offset) = (0, 0);
    let (mut in_fence, mut open_paragraph) = (false, false);
    for line in text.split_inclusive('\n') {
        offset += line.len();
        if !line.ends_with('\n') {
            break;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            if in_fence {
                end = offset;
            }
            in_fence = !in_fence;
            open_paragraph = false;
        } else if in_fence {
            continue;
        } else if trimmed.is_empty() {
            if open_paragraph {
                end = offset;
            }
            open_paragraph = false;
        } else {
            open_paragraph = true;
        }
    }
    end
}

/// How the composer writes the reasoning effort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum EffortDisplay {
    /// Its name ("High").
    #[default]
    Word,
    /// Bars that fill with the level.
    Bars,
}

/// The width of the preview browser beside a thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PreviewWidth {
    /// As wide as the chat column.
    #[default]
    Chat,
    /// The wide chat column's width, or the chat's if that is wider.
    Wide,
    /// Most of the window.
    Full,
}

impl PreviewWidth {
    pub const ALL: [PreviewWidth; 3] = [PreviewWidth::Chat, PreviewWidth::Wide, PreviewWidth::Full];

    /// The preview's width in rem with the chat column at `chat`; `None`
    /// takes as much of the window as the thread can spare.
    pub fn rems(self, chat: ChatWidth) -> Option<f32> {
        match self {
            PreviewWidth::Chat => chat.rems(),
            PreviewWidth::Wide => chat.rems().map(|c| c.max(ChatWidth::Wide.rems().unwrap_or(c))),
            PreviewWidth::Full => None,
        }
    }
}

/// How the window tells hosts apart when it shows a remote one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum HostMark {
    /// A thin band in the host's own color and pattern along the top of
    /// the window, beside its name.
    #[default]
    Artwork,
    /// Only the host's name.
    Name,
}

// ── Background activity ──────────────────────────────────────────────────

/// How eagerly the engine looks for news nobody asked for: pull request
/// checks and agent update checks. Nothing else polls. Schema 7.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ActivityProfile {
    #[default]
    Balanced,
    /// Twice as often.
    Performance,
    /// A quarter as often, and no background update checks.
    BatterySaver,
}

impl ActivityProfile {
    pub const ALL: [ActivityProfile; 3] =
        [ActivityProfile::Balanced, ActivityProfile::Performance, ActivityProfile::BatterySaver];

    /// The interval of a background check whose balanced interval is
    /// `base`.
    pub fn interval(self, base: std::time::Duration) -> std::time::Duration {
        match self {
            ActivityProfile::Balanced => base,
            ActivityProfile::Performance => base / 2,
            ActivityProfile::BatterySaver => base * 4,
        }
    }

    /// Whether agents' new versions are looked for in the background.
    pub fn checks_updates(self) -> bool {
        self != ActivityProfile::BatterySaver
    }
}

// ── Storage cleanup ──────────────────────────────────────────────────────

/// Files the engine deletes once they are old enough; 0 keeps them.
/// Schema 7.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct StorageCleanup {
    /// Rotated logs and crash reports older than this many days.
    pub logs_days: u16,
    /// The preview browser's screenshots, recordings and downloads older
    /// than this many days.
    pub browser_artifacts_days: u16,
}

impl Default for StorageCleanup {
    fn default() -> Self {
        Self { logs_days: 30, browser_artifacts_days: 14 }
    }
}

// ── New projects ─────────────────────────────────────────────────────────

/// What new projects and clones start with. Schema 7.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct NewProjectDefaults {
    /// The folder new projects and clones go in; empty is the home folder.
    pub base_dir: String,
    /// Clones go in `<base>/<host>/<owner>/<repo>`, as ghq lays them out,
    /// instead of `<base>/<repo>`.
    pub ghq_layout: bool,
    /// New worktrees branch from the remote's copy of the base branch,
    /// fetched first, rather than the local one.
    pub start_from_origin: bool,
}

impl NewProjectDefaults {
    /// The folder new projects go in, with `home` standing in for an empty
    /// setting and `~`.
    pub fn base(&self, home: &std::path::Path) -> std::path::PathBuf {
        match self.base_dir.as_str() {
            "" | "~" => home.to_path_buf(),
            dir => match dir.strip_prefix("~/").or_else(|| dir.strip_prefix("~\\")) {
                Some(rest) => home.join(rest),
                None => std::path::PathBuf::from(dir),
            },
        }
    }

    /// Where a clone of `url` goes; `None` when the URL names no
    /// repository.
    pub fn clone_dir(&self, url: &str, home: &std::path::Path) -> Option<std::path::PathBuf> {
        let (host, path) = clone_parts(url)?;
        let mut segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty() && *s != "." && *s != "..").collect();
        let repo = segments.pop()?.trim_end_matches(".git");
        if repo.is_empty() {
            return None;
        }
        let mut dir = self.base(home);
        if self.ghq_layout {
            dir.push(host);
            segments.iter().for_each(|s| dir.push(s));
        }
        Some(dir.join(repo))
    }
}

/// The host and path of a clone URL: `https://host/owner/repo(.git)`,
/// `ssh://git@host:22/owner/repo`, `git@host:owner/repo`, or `owner/repo`
/// on GitHub.
fn clone_parts(url: &str) -> Option<(String, String)> {
    let url = url.trim().trim_end_matches('/');
    if let Some((_, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = host.split(':').next().unwrap_or(host);
        return (!host.is_empty()).then(|| (host.to_lowercase(), path.to_owned()));
    }
    if let Some((user_host, path)) = url.split_once(':') {
        let host = user_host.rsplit_once('@').map_or(user_host, |(_, h)| h);
        return (!host.is_empty() && !path.is_empty()).then(|| (host.to_lowercase(), path.to_owned()));
    }
    let parts: Vec<&str> = url.split('/').collect();
    (parts.len() == 2 && parts.iter().all(|p| !p.is_empty())).then(|| ("github.com".to_owned(), url.to_owned()))
}

// ── Usage history ────────────────────────────────────────────────────────

/// The usage ledger's retention and the models the Usage page leaves out.
/// Schema 7.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct UsageHistory {
    /// Turns older than this many days leave the ledger; 0 keeps them all.
    pub retention_days: u16,
    /// Models (their ids or names, case ignored) the Usage page's totals
    /// and export leave out.
    pub hidden_models: Vec<String>,
}

impl UsageHistory {
    /// Whether turns of `model` count on the Usage page.
    pub fn shows(&self, model: &str) -> bool {
        !self.hidden_models.iter().any(|m| m.trim().eq_ignore_ascii_case(model.trim()))
    }

    /// The oldest end time kept at `now_ms`, when there is a limit.
    pub fn cutoff_ms(&self, now_ms: u64) -> Option<u64> {
        (self.retention_days > 0).then(|| now_ms.saturating_sub(u64::from(self.retention_days) * 24 * 60 * 60 * 1000))
    }
}

// ── Labs ─────────────────────────────────────────────────────────────────

/// Experimental features, each off until switched on. Schema 7.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct LabsSettings {
    /// Workflows: automations of several steps.
    pub workflows: bool,
    /// Linked environments: handing a thread to another host.
    pub linked_environments: bool,
    /// Sharing one thread with a guest.
    pub guest_sharing: bool,
    /// Suggested next prompts under a finished turn.
    pub prompt_suggestions: bool,
}

// ── Remote ───────────────────────────────────────────────────────────────

/// Which engine the client drives. Kept by the client, never by an engine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RemoteSettings {
    /// `ws://host:port/` of an `orbitd`; empty runs the engine in-process.
    pub host: String,
    /// The host's access token (`orbitd --print-token`).
    pub token: String,
}

impl RemoteSettings {
    pub fn is_remote(&self) -> bool {
        !self.host.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};

    #[test]
    fn settings_round_trip() {
        let mut s = Settings::default();
        s.appearance.dark_theme = "Tokyo Night".into();
        s.provider_mut(ProviderKind::Codex).binary = "C:/tools/codex.exe".into();
        s.provider_mut(ProviderKind::Codex).env.push(EnvVar::new("CODEX_HOME", "D:/codex"));
        let back: Settings = decode(&encode(&s)).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn new_threads_never_default_to_full_access() {
        let mut s = Settings::default();
        s.agents.default_access = Access::Full;
        assert_eq!(s.sanitized().agents.default_access, Access::AutoEdit);
    }

    #[test]
    fn sanitizing_clamps_sizes_and_drops_bad_env() {
        let mut s = Settings::default();
        s.appearance.ui_scale = 400;
        s.appearance.code_font_size = 2;
        let claude = s.provider_mut(ProviderKind::Claude);
        claude.binary = "  /opt/claude  ".into();
        claude.env = vec![EnvVar::new("1BAD", "x"), EnvVar::new("A", "1"), EnvVar::new("A", "2")];
        s.provider_mut(ProviderKind::Codex);
        let s = s.sanitized();
        assert_eq!(s.appearance.ui_scale, UI_SCALE_MAX);
        assert_eq!(s.appearance.code_font_size, CODE_FONT_MIN);
        let claude = s.provider(ProviderKind::Claude);
        assert_eq!(claude.binary, "/opt/claude");
        assert_eq!(claude.env, vec![EnvVar::new("A", "2")]);
        // Codex is at its defaults, so nothing is stored for it.
        assert_eq!(s.agents.providers.len(), 1);
        assert_eq!(s.clone().sanitized(), s);
    }

    #[test]
    fn instances_are_sanitized_and_launch_with_their_account() {
        let mut s = Settings::default();
        s.provider_mut(ProviderKind::Claude).env.push(EnvVar::new("HTTPS_PROXY", "http://p"));
        let work = ProviderInstance {
            id: " claude-work ".into(),
            kind: ProviderKind::Claude,
            enabled: true,
            config_dir: "/u/.claude-work".into(),
            env: vec![EnvVar::new("bad name", "x"), EnvVar::new("CLAUDE_CODE_USE_BEDROCK", "1")],
            ..Default::default()
        };
        s.agents.instances = vec![
            work.clone(),
            ProviderInstance { id: "claude".into(), kind: ProviderKind::Claude, enabled: true, ..Default::default() },
            ProviderInstance { id: "9lives".into(), ..Default::default() },
            ProviderInstance { id: "claude-work".into(), ..Default::default() },
        ];
        let s = s.sanitized();
        assert_eq!(s.agents.instances.len(), 1, "built-in ids, bad slugs and duplicates are dropped");
        let work = &s.agents.instances[0];
        assert_eq!(work.id, "claude-work");
        let (binary, env) = work.launch(&s.provider(ProviderKind::Claude));
        assert_eq!(binary, None);
        assert_eq!(
            env,
            vec![
                ("HTTPS_PROXY".to_owned(), "http://p".to_owned()),
                ("CLAUDE_CONFIG_DIR".to_owned(), "/u/.claude-work".to_owned()),
                ("CLAUDE_CODE_USE_BEDROCK".to_owned(), "1".to_owned()),
            ]
        );
        assert!(!work.shares_sessions_with(&ProviderInstance::builtin(ProviderKind::Claude)));
    }

    #[test]
    fn a_built_in_instance_is_kept_only_to_switch_it_off() {
        let mut s = Settings::default();
        s.agents.instances = vec![ProviderInstance {
            id: "codex".into(),
            kind: ProviderKind::Claude,
            enabled: false,
            binary: "/opt/codex".into(),
            config_dir: "~/.codex-2".into(),
            ..Default::default()
        }];
        let s = s.sanitized();
        assert_eq!(s.agents.instances, [ProviderInstance { id: "codex".into(), kind: ProviderKind::Codex, ..Default::default() }]);
        assert_eq!(s.clone().sanitized(), s);
    }

    #[test]
    fn paragraph_streaming_shows_finished_blocks_only() {
        let p = StreamingMode::Paragraph;
        assert_eq!(p.visible("Half a sent"), "");
        assert_eq!(p.visible("One.\n\nTwo is still"), "One.\n\n");
        assert_eq!(p.visible("One.\n\n```rust\nfn a() {}\n"), "One.\n\n", "an open fence waits");
        let closed = "One.\n\n```rust\nfn a() {}\n\nfn b() {}\n```\nAfter";
        assert_eq!(p.visible(closed), "One.\n\n```rust\nfn a() {}\n\nfn b() {}\n```\n", "a blank line in a fence ends nothing");
        assert_eq!(StreamingMode::Live.visible("abc"), "abc");
        assert_eq!(StreamingMode::Turn.visible("abc"), "");
    }

    #[test]
    fn clones_go_under_the_base_folder_in_either_layout() {
        let home = std::path::Path::new("/home/u");
        let mut d = NewProjectDefaults::default();
        assert_eq!(d.clone_dir("https://github.com/acme/rocket.git", home), Some(home.join("rocket")));
        d.base_dir = "~/src".into();
        d.ghq_layout = true;
        let src = home.join("src");
        assert_eq!(d.clone_dir("git@GitLab.com:group/sub/app.git", home), Some(src.join("gitlab.com/group/sub/app")));
        assert_eq!(d.clone_dir("ssh://git@host:2222/o/r", home), Some(src.join("host/o/r")));
        assert_eq!(d.clone_dir("acme/rocket", home), Some(src.join("github.com/acme/rocket")));
        assert_eq!(d.clone_dir("https://x.org/../", home), None);
        assert_eq!(d.clone_dir("nonsense", home), None);
    }

    #[test]
    fn activity_profiles_scale_background_checks() {
        let base = std::time::Duration::from_secs(60);
        assert_eq!(ActivityProfile::Balanced.interval(base), base);
        assert_eq!(ActivityProfile::Performance.interval(base).as_secs(), 30);
        assert_eq!(ActivityProfile::BatterySaver.interval(base).as_secs(), 240);
        assert!(!ActivityProfile::BatterySaver.checks_updates());
        assert_eq!(PreviewWidth::Wide.rems(ChatWidth::Narrow), Some(66.));
        assert_eq!(PreviewWidth::Chat.rems(ChatWidth::Full), None);
    }

    #[test]
    fn env_text_parses_and_formats() {
        let env = parse_env("# proxy\nHTTPS_PROXY=http://p:8080\n\nBAD LINE\nURL=a=b\n 9X=no");
        assert_eq!(env, vec![EnvVar::new("HTTPS_PROXY", "http://p:8080"), EnvVar::new("URL", "a=b")]);
        assert_eq!(parse_env(&format_env(&env)), env);
    }
}
