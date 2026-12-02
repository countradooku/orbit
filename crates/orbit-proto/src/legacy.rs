//! Readers for records written by older versions of Orbit.
//!
//! Neither wire format is self-describing: a struct that gains a field no
//! longer decodes from old bytes. The durable logs therefore carry a schema
//! version (see `orbit-core`'s store), and each version that changed a
//! logged type keeps a frozen copy of the old layout here with a conversion
//! to the current one.
//!
//! Schemas 1 to 4 were written in `bitcode`; schema 5 switched to `wincode`
//! (`crate::codec`). Schemas 4 and 5 are read through the frozen `v5`
//! copies (bitcode and wincode derives respectively); types they don't
//! freeze are read through the current types' derives in both formats, so
//! before such a type changes, its old layout must be frozen here too.
//!
//! Rules for changing logged types (`Event`, `Thread`, `ThreadConfig`,
//! `Project`, `Item` and everything inside them):
//!
//! * Appending an enum variant is compatible while there are fewer than 256
//!   (`u8` tags). In schemas 1 to 4 (bitcode) the variant count also had to
//!   stay within its packing class (2, 3, 4, 6, 16, 256).
//! * Adding, removing or reordering a struct field always needs a new
//!   schema version and a frozen copy of the old struct here, and of
//!   everything that contains it (an `Item` field freezes `Item`,
//!   `ItemBody`, `Event`…). The schema version covers thread timeline logs
//!   too (their records are `Item`s); older versions' copies refer to the
//!   newest frozen copy of what they contain.

use bitcode::{Decode, Encode};

use crate::codec::FrameError;
use crate::ids::*;
use crate::model::*;
use crate::wire::*;

/// Version 1: logs without a version header, written before provider
/// instances. Its `Event` is the layout with `SettingsChanged`; logs from
/// before settings existed decode the same, except for records that were
/// never meant to be logged (see [`decode_envelope`]).
pub mod v1 {
    use super::*;
    use crate::settings::{
        AdvancedSettings, ComposerSettings, EnvVar, NotificationSettings, WorkspaceSettings,
    };
    use super::v6::GeneralSettings;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
    pub enum ProviderKind {
        Claude,
        Codex,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    pub struct ThreadConfig {
        pub provider: ProviderKind,
        pub model: String,
        pub options: Vec<OptionValue>,
        pub mode: Mode,
        pub access: Access,
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub struct Thread {
        pub id: ThreadId,
        pub project: Option<ProjectId>,
        pub title: String,
        pub config: ThreadConfig,
        pub workspace: Workspace,
        pub status: ThreadStatus,
        pub created_ms: u64,
        pub updated_ms: u64,
        pub session: Option<String>,
        pub parent: Option<ThreadId>,
        pub archived: bool,
        pub pinned: bool,
        pub unread: bool,
        pub usage: Usage,
        pub turns: u32,
        pub queued: u32,
        pub pending: Vec<v3::PendingRequest>,
        pub settled_ms: Option<u64>,
        pub snoozed_until: Option<u64>,
        pub woke: bool,
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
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
        pub quota: Vec<QuotaWindow>,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    pub struct ProviderSettings {
        pub kind: ProviderKind,
        pub binary: String,
        pub env: Vec<EnvVar>,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    pub struct AgentSettings {
        pub default_access: Access,
        pub providers: Vec<ProviderSettings>,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    pub struct Settings {
        pub general: GeneralSettings,
        pub appearance: v3::AppearanceSettings,
        pub composer: ComposerSettings,
        pub agents: AgentSettings,
        pub workspace: WorkspaceSettings,
        pub review: v3::ReviewSettings,
        pub notifications: NotificationSettings,
        pub advanced: AdvancedSettings,
    }

    /// `Event` as version 1 wrote it. Variants that never reach the log are
    /// kept so variant indices and layout match.
    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub enum Event {
        ProjectUpserted(Project),
        ProjectRemoved(ProjectId),
        ThreadUpserted(Thread),
        ThreadRemoved(ThreadId),
        ItemUpserted { thread: ThreadId, item: v3::Item },
        ItemDelta { thread: ThreadId, item: ItemId, delta: Delta },
        ItemRemoved { thread: ThreadId, item: ItemId },
        Providers(Vec<ProviderInfo>),
        DefaultsChanged(ThreadConfig),
        SettingsChanged(Settings),
        WorkspaceChanged { thread: ThreadId, files: Vec<FileChange> },
        UsageChanged { thread: ThreadId, usage: Usage },
        Conflicts(Vec<Conflict>),
        TerminalOutput { term: TermId, data: Vec<u8> },
        TimelineMark { thread: ThreadId, mark: u64 },
        TerminalExited { term: TermId, code: Option<i32> },
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub struct Envelope {
        pub seq: u64,
        pub event: Event,
    }

    impl From<ProviderKind> for crate::model::ProviderKind {
        fn from(kind: ProviderKind) -> Self {
            match kind {
                ProviderKind::Claude => crate::model::ProviderKind::Claude,
                ProviderKind::Codex => crate::model::ProviderKind::Codex,
            }
        }
    }

    impl From<ThreadConfig> for crate::model::ThreadConfig {
        fn from(c: ThreadConfig) -> Self {
            crate::model::ThreadConfig {
                provider: c.provider.into(),
                model: c.model,
                options: c.options,
                mode: c.mode,
                access: c.access,
                instance: String::new(),
            }
        }
    }

    impl From<Thread> for crate::model::Thread {
        fn from(t: Thread) -> Self {
            crate::model::Thread {
                id: t.id,
                project: t.project,
                title: t.title,
                config: t.config.into(),
                workspace: t.workspace,
                status: t.status,
                created_ms: t.created_ms,
                updated_ms: t.updated_ms,
                session: t.session,
                parent: t.parent,
                archived: t.archived,
                pinned: t.pinned,
                unread: t.unread,
                usage: t.usage,
                turns: t.turns,
                queued: t.queued,
                pending: t.pending.into_iter().map(Into::into).collect(),
                settled_ms: t.settled_ms,
                snoozed_until: t.snoozed_until,
                woke: t.woke,
                ..Default::default()
            }
        }
    }

    impl From<ProviderInfo> for crate::model::ProviderInfo {
        fn from(p: ProviderInfo) -> Self {
            crate::model::ProviderInfo {
                kind: p.kind.into(),
                installed: p.installed,
                version: p.version,
                signed_in: p.signed_in,
                account: p.account,
                binary: p.binary,
                models: p.models,
                modes: p.modes,
                slash_commands: p.slash_commands,
                message: p.message,
                quota: p.quota,
                instance: String::new(),
                name: String::new(),
                skills: Vec::new(),
            }
        }
    }

    impl From<Settings> for crate::settings::Settings {
        fn from(s: Settings) -> Self {
            crate::settings::Settings {
                general: s.general.into(),
                appearance: s.appearance.into(),
                composer: s.composer,
                agents: crate::settings::AgentSettings {
                    default_access: s.agents.default_access,
                    providers: s
                        .agents
                        .providers
                        .into_iter()
                        .map(|p| crate::settings::ProviderSettings { kind: p.kind.into(), binary: p.binary, env: p.env })
                        .collect(),
                    instances: Vec::new(),
                    generate_titles: true,
                },
                workspace: s.workspace,
                review: s.review.into(),
                notifications: s.notifications,
                advanced: s.advanced,
                ..Default::default()
            }
        }
    }

    impl From<Event> for crate::wire::Event {
        fn from(event: Event) -> Self {
            use crate::wire::Event as E;
            match event {
                Event::ProjectUpserted(p) => E::ProjectUpserted(Box::new(p)),
                Event::ProjectRemoved(id) => E::ProjectRemoved(id),
                Event::ThreadUpserted(t) => E::ThreadUpserted(Box::new(t.into())),
                Event::ThreadRemoved(id) => E::ThreadRemoved(id),
                Event::ItemUpserted { thread, item } => E::ItemUpserted { thread, item: Box::new(item.into()) },
                Event::ItemDelta { thread, item, delta } => E::ItemDelta { thread, item, delta },
                Event::ItemRemoved { thread, item } => E::ItemRemoved { thread, item },
                Event::Providers(list) => E::Providers(list.into_iter().map(Into::into).collect()),
                Event::DefaultsChanged(c) => E::DefaultsChanged(Box::new(c.into())),
                Event::SettingsChanged(s) => E::SettingsChanged(Box::new(s.into())),
                Event::WorkspaceChanged { thread, files } => E::WorkspaceChanged { thread, files },
                Event::UsageChanged { thread, usage } => E::UsageChanged { thread, usage },
                Event::Conflicts(c) => E::Conflicts(c),
                Event::TerminalOutput { term, data } => E::TerminalOutput { term, data },
                Event::TimelineMark { thread, mark } => E::TimelineMark { thread, mark },
                Event::TerminalExited { term, code } => E::TerminalExited { term, code },
            }
        }
    }
}

/// Version 2: versioned logs with provider instances, before drafts.
/// `Event` had 16 variants; `DraftSaved` made it 17, past the 16-variant
/// packing class, so version 2 records are read with their own layout
/// rather than trusting the new one to agree. Its threads and items are
/// version 3's.
pub mod v2 {
    use super::*;
    use v3::Settings;

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub enum Event {
        ProjectUpserted(Project),
        ProjectRemoved(ProjectId),
        ThreadUpserted(v3::Thread),
        ThreadRemoved(ThreadId),
        ItemUpserted { thread: ThreadId, item: v3::Item },
        ItemDelta { thread: ThreadId, item: ItemId, delta: Delta },
        ItemRemoved { thread: ThreadId, item: ItemId },
        Providers(Vec<ProviderInfo>),
        DefaultsChanged(ThreadConfig),
        SettingsChanged(Settings),
        WorkspaceChanged { thread: ThreadId, files: Vec<FileChange> },
        UsageChanged { thread: ThreadId, usage: Usage },
        Conflicts(Vec<Conflict>),
        TerminalOutput { term: TermId, data: Vec<u8> },
        TimelineMark { thread: ThreadId, mark: u64 },
        TerminalExited { term: TermId, code: Option<i32> },
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub struct Envelope {
        pub seq: u64,
        pub event: Event,
    }

    impl From<Event> for crate::wire::Event {
        fn from(event: Event) -> Self {
            use crate::wire::Event as E;
            match event {
                Event::ProjectUpserted(p) => E::ProjectUpserted(Box::new(p)),
                Event::ProjectRemoved(id) => E::ProjectRemoved(id),
                Event::ThreadUpserted(t) => E::ThreadUpserted(Box::new(t.into())),
                Event::ThreadRemoved(id) => E::ThreadRemoved(id),
                Event::ItemUpserted { thread, item } => E::ItemUpserted { thread, item: Box::new(item.into()) },
                Event::ItemDelta { thread, item, delta } => E::ItemDelta { thread, item, delta },
                Event::ItemRemoved { thread, item } => E::ItemRemoved { thread, item },
                Event::Providers(list) => E::Providers(list),
                Event::DefaultsChanged(c) => E::DefaultsChanged(Box::new(c)),
                Event::SettingsChanged(s) => E::SettingsChanged(Box::new(s.into())),
                Event::WorkspaceChanged { thread, files } => E::WorkspaceChanged { thread, files },
                Event::UsageChanged { thread, usage } => E::UsageChanged { thread, usage },
                Event::Conflicts(c) => E::Conflicts(c),
                Event::TerminalOutput { term, data } => E::TerminalOutput { term, data },
                Event::TimelineMark { thread, mark } => E::TimelineMark { thread, mark },
                Event::TerminalExited { term, code } => E::TerminalExited { term, code },
            }
        }
    }
}

/// Version 3: drafts, before question options carried descriptions and
/// before the clock and review-sheet settings. `RequestKind::Question`
/// listed its options as bare labels; everything that holds a request (a
/// thread's pending requests, a timeline item, and the events that carry
/// them) and the settings are frozen here with that layout. Thread
/// timeline logs written before version 4 have no version header and use
/// these items too.
pub mod v3 {
    use super::*;
    use crate::settings::{
        AdvancedSettings, AgentSettings, ChatWidth, ColorMode, ComposerSettings, Motion,
        NotificationSettings, WorkspaceSettings,
    };
    use super::v6::GeneralSettings;

    /// Before the clock setting.
    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    pub struct AppearanceSettings {
        pub mode: ColorMode,
        pub light_theme: String,
        pub dark_theme: String,
        pub ui_scale: u16,
        pub code_font_size: u16,
        pub chat_width: ChatWidth,
        pub motion: Motion,
    }

    /// Before the review sheet's wrap, palette and test-file toggles were
    /// saved.
    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    pub struct ReviewSettings {
        pub split: bool,
        pub collapse_files: bool,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    pub struct Settings {
        pub general: GeneralSettings,
        pub appearance: AppearanceSettings,
        pub composer: ComposerSettings,
        pub agents: AgentSettings,
        pub workspace: WorkspaceSettings,
        pub review: ReviewSettings,
        pub notifications: NotificationSettings,
        pub advanced: AdvancedSettings,
    }

    impl From<AppearanceSettings> for crate::settings::AppearanceSettings {
        fn from(a: AppearanceSettings) -> Self {
            crate::settings::AppearanceSettings {
                mode: a.mode,
                light_theme: a.light_theme,
                dark_theme: a.dark_theme,
                ui_scale: a.ui_scale,
                code_font_size: a.code_font_size,
                chat_width: a.chat_width,
                motion: a.motion,
                ..Default::default()
            }
        }
    }

    impl From<ReviewSettings> for crate::settings::ReviewSettings {
        fn from(r: ReviewSettings) -> Self {
            crate::settings::ReviewSettings { split: r.split, collapse_files: r.collapse_files, ..Default::default() }
        }
    }

    impl From<Settings> for crate::settings::Settings {
        fn from(s: Settings) -> Self {
            crate::settings::Settings {
                general: s.general.into(),
                appearance: s.appearance.into(),
                composer: s.composer,
                agents: s.agents,
                workspace: s.workspace,
                review: s.review.into(),
                notifications: s.notifications,
                advanced: s.advanced,
                ..Default::default()
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub enum RequestKind {
        Command { command: String, cwd: String, reason: String },
        FileChange { path: String, diff: String },
        Tool { name: String, input: String },
        Question { question: String, options: Vec<String>, multi_select: bool },
        Plan { plan: String },
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub struct AgentRequest {
        pub id: RequestId,
        pub provider_ref: String,
        pub kind: RequestKind,
        pub resolution: Option<Decision>,
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub struct PendingRequest {
        pub item: ItemId,
        pub request: AgentRequest,
        pub created_ms: u64,
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub enum ItemBody {
        User(UserMessage),
        Assistant { text: String },
        Reasoning { text: String },
        Tool(ToolCall),
        Plan { steps: Vec<PlanStep> },
        Request(AgentRequest),
        Notice { level: NoticeLevel, text: String },
        TurnEnd(TurnSummary),
        Handoff(Handoff),
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub struct Item {
        pub id: ItemId,
        pub turn: u32,
        pub status: ItemStatus,
        pub body: ItemBody,
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub struct Thread {
        pub id: ThreadId,
        pub project: Option<ProjectId>,
        pub title: String,
        pub config: ThreadConfig,
        pub workspace: Workspace,
        pub status: ThreadStatus,
        pub created_ms: u64,
        pub updated_ms: u64,
        pub session: Option<String>,
        pub parent: Option<ThreadId>,
        pub archived: bool,
        pub pinned: bool,
        pub unread: bool,
        pub usage: Usage,
        pub turns: u32,
        pub queued: u32,
        pub pending: Vec<PendingRequest>,
        pub settled_ms: Option<u64>,
        pub snoozed_until: Option<u64>,
        pub woke: bool,
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub enum Event {
        ProjectUpserted(Project),
        ProjectRemoved(ProjectId),
        ThreadUpserted(Thread),
        ThreadRemoved(ThreadId),
        ItemUpserted { thread: ThreadId, item: Item },
        ItemDelta { thread: ThreadId, item: ItemId, delta: Delta },
        ItemRemoved { thread: ThreadId, item: ItemId },
        Providers(Vec<ProviderInfo>),
        DefaultsChanged(ThreadConfig),
        SettingsChanged(Settings),
        WorkspaceChanged { thread: ThreadId, files: Vec<FileChange> },
        UsageChanged { thread: ThreadId, usage: Usage },
        Conflicts(Vec<Conflict>),
        TerminalOutput { term: TermId, data: Vec<u8> },
        TimelineMark { thread: ThreadId, mark: u64 },
        TerminalExited { term: TermId, code: Option<i32> },
        DraftSaved { target: DraftTarget, draft: Draft },
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    pub struct Envelope {
        pub seq: u64,
        pub event: Event,
    }

    impl From<RequestKind> for crate::model::RequestKind {
        fn from(kind: RequestKind) -> Self {
            use crate::model::RequestKind as K;
            match kind {
                RequestKind::Command { command, cwd, reason } => K::Command { command, cwd, reason },
                RequestKind::FileChange { path, diff } => K::FileChange { path, diff },
                RequestKind::Tool { name, input } => K::Tool { name, input },
                RequestKind::Question { question, options, multi_select } => {
                    K::Question { header: String::new(), question, options: options.into_iter().map(Into::into).collect(), multi_select }
                }
                RequestKind::Plan { plan } => K::Plan { plan },
            }
        }
    }

    impl From<AgentRequest> for crate::model::AgentRequest {
        fn from(r: AgentRequest) -> Self {
            crate::model::AgentRequest {
                id: r.id,
                provider_ref: r.provider_ref,
                kind: r.kind.into(),
                resolution: r.resolution,
                choices: Vec::new(),
            }
        }
    }

    impl From<PendingRequest> for crate::model::PendingRequest {
        fn from(p: PendingRequest) -> Self {
            crate::model::PendingRequest { item: p.item, request: p.request.into(), created_ms: p.created_ms }
        }
    }

    impl From<ItemBody> for crate::model::ItemBody {
        fn from(body: ItemBody) -> Self {
            use crate::model::ItemBody as B;
            match body {
                ItemBody::User(m) => B::User(m),
                ItemBody::Assistant { text } => B::Assistant { text },
                ItemBody::Reasoning { text } => B::Reasoning { text },
                ItemBody::Tool(call) => B::Tool(call),
                ItemBody::Plan { steps } => B::Plan { steps },
                ItemBody::Request(r) => B::Request(r.into()),
                ItemBody::Notice { level, text } => B::Notice { level, text },
                ItemBody::TurnEnd(summary) => B::TurnEnd(summary),
                ItemBody::Handoff(handoff) => B::Handoff(handoff),
            }
        }
    }

    impl From<Item> for crate::model::Item {
        fn from(i: Item) -> Self {
            crate::model::Item { id: i.id, turn: i.turn, status: i.status, body: i.body.into() }
        }
    }

    impl From<Thread> for crate::model::Thread {
        fn from(t: Thread) -> Self {
            crate::model::Thread {
                id: t.id,
                project: t.project,
                title: t.title,
                config: t.config,
                workspace: t.workspace,
                status: t.status,
                created_ms: t.created_ms,
                updated_ms: t.updated_ms,
                session: t.session,
                parent: t.parent,
                archived: t.archived,
                pinned: t.pinned,
                unread: t.unread,
                usage: t.usage,
                turns: t.turns,
                queued: t.queued,
                pending: t.pending.into_iter().map(Into::into).collect(),
                settled_ms: t.settled_ms,
                snoozed_until: t.snoozed_until,
                woke: t.woke,
                ..Default::default()
            }
        }
    }

    impl From<Event> for crate::wire::Event {
        fn from(event: Event) -> Self {
            use crate::wire::Event as E;
            match event {
                Event::ProjectUpserted(p) => E::ProjectUpserted(Box::new(p)),
                Event::ProjectRemoved(id) => E::ProjectRemoved(id),
                Event::ThreadUpserted(t) => E::ThreadUpserted(Box::new(t.into())),
                Event::ThreadRemoved(id) => E::ThreadRemoved(id),
                Event::ItemUpserted { thread, item } => E::ItemUpserted { thread, item: Box::new(item.into()) },
                Event::ItemDelta { thread, item, delta } => E::ItemDelta { thread, item, delta },
                Event::ItemRemoved { thread, item } => E::ItemRemoved { thread, item },
                Event::Providers(list) => E::Providers(list),
                Event::DefaultsChanged(c) => E::DefaultsChanged(Box::new(c)),
                Event::SettingsChanged(s) => E::SettingsChanged(Box::new(s.into())),
                Event::WorkspaceChanged { thread, files } => E::WorkspaceChanged { thread, files },
                Event::UsageChanged { thread, usage } => E::UsageChanged { thread, usage },
                Event::Conflicts(c) => E::Conflicts(c),
                Event::TerminalOutput { term, data } => E::TerminalOutput { term, data },
                Event::TimelineMark { thread, mark } => E::TimelineMark { thread, mark },
                Event::TerminalExited { term, code } => E::TerminalExited { term, code },
                Event::DraftSaved { target, draft } => E::DraftSaved { target, draft: Box::new(draft) },
            }
        }
    }
}

/// Versions 4 (bitcode) and 5 (wincode), before schema 6 added the
/// session and maintenance settings, the terminal font size, side chats
/// and thread links, question headers and option previews, and choices
/// offered with a request. Its `Event` stops at the last variant ever
/// logged; the later ones are ephemeral. Timeline logs of these versions
/// hold [`v5::Item`]s.
pub mod v5 {
    use super::*;
    use crate::automation::AutomationRun;
    use super::v7::Automation;
    use crate::bots::BotsState;
    use crate::guard::GuardSettings;
    use crate::settings::{
        AdvancedSettings, AgentSettings, ChatWidth, ClockFormat, ColorMode, ComposerSettings,
        Motion, NotificationSettings, ReviewSettings, WorkspaceSettings,
    };
    use super::v6::GeneralSettings;
    use crate::status::{TerminalAgent, ThreadLive};
    use crate::teams::TeamEvent;
    use crate::workspace::ProjectConfig;

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct AppearanceSettings {
        pub mode: ColorMode,
        pub light_theme: String,
        pub dark_theme: String,
        pub ui_scale: u16,
        pub code_font_size: u16,
        pub chat_width: ChatWidth,
        pub motion: Motion,
        pub clock: ClockFormat,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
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
    }

    impl From<Settings> for crate::settings::Settings {
        fn from(s: Settings) -> Self {
            let a = s.appearance;
            crate::settings::Settings {
                general: s.general.into(),
                appearance: crate::settings::AppearanceSettings {
                    mode: a.mode,
                    light_theme: a.light_theme,
                    dark_theme: a.dark_theme,
                    ui_scale: a.ui_scale,
                    code_font_size: a.code_font_size,
                    chat_width: a.chat_width,
                    motion: a.motion,
                    clock: a.clock,
                    ..Default::default()
                },
                composer: s.composer,
                agents: s.agents,
                workspace: s.workspace,
                review: s.review,
                notifications: s.notifications,
                advanced: s.advanced,
                ..Default::default()
            }
        }
    }

    /// Before option previews.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct QuestionOption {
        pub label: String,
        pub description: String,
    }

    /// Before question headers.
    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub enum RequestKind {
        Command { command: String, cwd: String, reason: String },
        FileChange { path: String, diff: String },
        Tool { name: String, input: String },
        Question { question: String, options: Vec<QuestionOption>, multi_select: bool },
        Plan { plan: String },
    }

    /// Before provider-offered choices.
    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct AgentRequest {
        pub id: RequestId,
        pub provider_ref: String,
        pub kind: RequestKind,
        pub resolution: Option<Decision>,
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct PendingRequest {
        pub item: ItemId,
        pub request: AgentRequest,
        pub created_ms: u64,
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
        Handoff(Handoff),
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct Item {
        pub id: ItemId,
        pub turn: u32,
        pub status: ItemStatus,
        pub body: ItemBody,
    }

    /// Before side chats and links.
    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct Thread {
        pub id: ThreadId,
        pub project: Option<ProjectId>,
        pub title: String,
        pub config: ThreadConfig,
        pub workspace: Workspace,
        pub status: ThreadStatus,
        pub created_ms: u64,
        pub updated_ms: u64,
        pub session: Option<String>,
        pub parent: Option<ThreadId>,
        pub archived: bool,
        pub pinned: bool,
        pub unread: bool,
        pub usage: Usage,
        pub turns: u32,
        pub queued: u32,
        pub pending: Vec<PendingRequest>,
        pub settled_ms: Option<u64>,
        pub snoozed_until: Option<u64>,
        pub woke: bool,
    }

    impl From<QuestionOption> for crate::model::QuestionOption {
        fn from(o: QuestionOption) -> Self {
            crate::model::QuestionOption::new(o.label, o.description)
        }
    }

    impl From<RequestKind> for crate::model::RequestKind {
        fn from(kind: RequestKind) -> Self {
            use crate::model::RequestKind as K;
            match kind {
                RequestKind::Command { command, cwd, reason } => K::Command { command, cwd, reason },
                RequestKind::FileChange { path, diff } => K::FileChange { path, diff },
                RequestKind::Tool { name, input } => K::Tool { name, input },
                RequestKind::Question { question, options, multi_select } => K::Question {
                    header: String::new(),
                    question,
                    options: options.into_iter().map(Into::into).collect(),
                    multi_select,
                },
                RequestKind::Plan { plan } => K::Plan { plan },
            }
        }
    }

    impl From<AgentRequest> for crate::model::AgentRequest {
        fn from(r: AgentRequest) -> Self {
            crate::model::AgentRequest {
                id: r.id,
                provider_ref: r.provider_ref,
                kind: r.kind.into(),
                resolution: r.resolution,
                choices: Vec::new(),
            }
        }
    }

    impl From<PendingRequest> for crate::model::PendingRequest {
        fn from(p: PendingRequest) -> Self {
            crate::model::PendingRequest { item: p.item, request: p.request.into(), created_ms: p.created_ms }
        }
    }

    impl From<ItemBody> for crate::model::ItemBody {
        fn from(body: ItemBody) -> Self {
            use crate::model::ItemBody as B;
            match body {
                ItemBody::User(m) => B::User(m),
                ItemBody::Assistant { text } => B::Assistant { text },
                ItemBody::Reasoning { text } => B::Reasoning { text },
                ItemBody::Tool(call) => B::Tool(call),
                ItemBody::Plan { steps } => B::Plan { steps },
                ItemBody::Request(r) => B::Request(r.into()),
                ItemBody::Notice { level, text } => B::Notice { level, text },
                ItemBody::TurnEnd(summary) => B::TurnEnd(summary),
                ItemBody::Handoff(handoff) => B::Handoff(handoff),
            }
        }
    }

    impl From<Item> for crate::model::Item {
        fn from(i: Item) -> Self {
            crate::model::Item { id: i.id, turn: i.turn, status: i.status, body: i.body.into() }
        }
    }

    impl From<Thread> for crate::model::Thread {
        fn from(t: Thread) -> Self {
            crate::model::Thread {
                id: t.id,
                project: t.project,
                title: t.title,
                config: t.config,
                workspace: t.workspace,
                status: t.status,
                created_ms: t.created_ms,
                updated_ms: t.updated_ms,
                session: t.session,
                parent: t.parent,
                archived: t.archived,
                pinned: t.pinned,
                unread: t.unread,
                usage: t.usage,
                turns: t.turns,
                queued: t.queued,
                pending: t.pending.into_iter().map(Into::into).collect(),
                settled_ms: t.settled_ms,
                snoozed_until: t.snoozed_until,
                woke: t.woke,
                side: false,
                links: Vec::new(),
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub enum Event {
        ProjectUpserted(Box<Project>),
        ProjectRemoved(ProjectId),
        ThreadUpserted(Box<Thread>),
        ThreadRemoved(ThreadId),
        ItemUpserted { thread: ThreadId, item: Box<Item> },
        ItemDelta { thread: ThreadId, item: ItemId, delta: Delta },
        ItemRemoved { thread: ThreadId, item: ItemId },
        Providers(Vec<ProviderInfo>),
        DefaultsChanged(Box<ThreadConfig>),
        SettingsChanged(Box<Settings>),
        WorkspaceChanged { thread: ThreadId, files: Vec<FileChange> },
        UsageChanged { thread: ThreadId, usage: Usage },
        Conflicts(Vec<Conflict>),
        TerminalOutput { term: TermId, data: Vec<u8> },
        TimelineMark { thread: ThreadId, mark: u64 },
        TerminalExited { term: TermId, code: Option<i32> },
        DraftSaved { target: DraftTarget, draft: Box<Draft> },
        ThreadLive { thread: ThreadId, live: Box<ThreadLive> },
        TerminalAgent { term: TermId, agent: Option<Box<TerminalAgent>> },
        AutomationUpserted(Box<Automation>),
        AutomationRemoved(AutomationId),
        AutomationRun(Box<AutomationRun>),
        Bots(Box<BotsState>),
        GuardChanged(GuardSettings),
        Team(TeamEvent),
        ProjectConfigChanged { project: ProjectId, config: Box<ProjectConfig> },
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct Envelope {
        pub seq: u64,
        pub event: Event,
    }

    impl From<Event> for crate::wire::Event {
        fn from(event: Event) -> Self {
            use crate::wire::Event as E;
            match event {
                Event::ProjectUpserted(p) => E::ProjectUpserted(p),
                Event::ProjectRemoved(id) => E::ProjectRemoved(id),
                Event::ThreadUpserted(t) => E::ThreadUpserted(Box::new((*t).into())),
                Event::ThreadRemoved(id) => E::ThreadRemoved(id),
                Event::ItemUpserted { thread, item } => E::ItemUpserted { thread, item: Box::new((*item).into()) },
                Event::ItemDelta { thread, item, delta } => E::ItemDelta { thread, item, delta },
                Event::ItemRemoved { thread, item } => E::ItemRemoved { thread, item },
                Event::Providers(list) => E::Providers(list),
                Event::DefaultsChanged(c) => E::DefaultsChanged(c),
                Event::SettingsChanged(s) => E::SettingsChanged(Box::new((*s).into())),
                Event::WorkspaceChanged { thread, files } => E::WorkspaceChanged { thread, files },
                Event::UsageChanged { thread, usage } => E::UsageChanged { thread, usage },
                Event::Conflicts(c) => E::Conflicts(c),
                Event::TerminalOutput { term, data } => E::TerminalOutput { term, data },
                Event::TimelineMark { thread, mark } => E::TimelineMark { thread, mark },
                Event::TerminalExited { term, code } => E::TerminalExited { term, code },
                Event::DraftSaved { target, draft } => E::DraftSaved { target, draft },
                Event::ThreadLive { thread, live } => E::ThreadLive { thread, live },
                Event::TerminalAgent { term, agent } => E::TerminalAgent { term, agent },
                Event::AutomationUpserted(a) => E::AutomationUpserted(Box::new((*a).into())),
                Event::AutomationRemoved(id) => E::AutomationRemoved(id),
                Event::AutomationRun(r) => E::AutomationRun(r),
                Event::Bots(b) => E::Bots(b),
                Event::GuardChanged(g) => E::GuardChanged(g),
                Event::Team(t) => E::Team(t),
                Event::ProjectConfigChanged { project, config } => E::ProjectConfigChanged { project, config },
            }
        }
    }
}

/// Version 6, before schema 7 added the chat, background activity, storage
/// cleanup, new project and labs settings and more confirmations. Only the
/// settings changed: threads and timeline items are read with the current
/// types. Its `Event` stops at the last variant ever logged.
pub mod v6 {
    use super::*;
    use crate::automation::AutomationRun;
    use super::v7::Automation;
    use crate::bots::BotsState;
    use crate::guard::GuardSettings;
    use crate::settings::{
        AdvancedSettings, AgentSettings, AppearanceSettings, ComposerSettings, MaintenanceSettings,
        NotificationSettings, ReviewSettings, SessionSettings, WorkspaceSettings,
    };
    use crate::status::{TerminalAgent, ThreadLive};
    use crate::teams::TeamEvent;
    use crate::workspace::ProjectConfig;

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct GeneralSettings {
        pub confirm_delete: bool,
    }

    impl From<GeneralSettings> for crate::settings::GeneralSettings {
        fn from(g: GeneralSettings) -> Self {
            crate::settings::GeneralSettings { confirm_delete: g.confirm_delete, ..Default::default() }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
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
        pub sessions: SessionSettings,
        pub maintenance: MaintenanceSettings,
    }

    impl From<Settings> for crate::settings::Settings {
        fn from(s: Settings) -> Self {
            crate::settings::Settings {
                general: s.general.into(),
                appearance: s.appearance,
                composer: s.composer,
                agents: s.agents,
                workspace: s.workspace,
                review: s.review,
                notifications: s.notifications,
                advanced: s.advanced,
                sessions: s.sessions,
                maintenance: s.maintenance,
                ..Default::default()
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub enum Event {
        ProjectUpserted(Box<Project>),
        ProjectRemoved(ProjectId),
        ThreadUpserted(Box<Thread>),
        ThreadRemoved(ThreadId),
        ItemUpserted { thread: ThreadId, item: Box<Item> },
        ItemDelta { thread: ThreadId, item: ItemId, delta: Delta },
        ItemRemoved { thread: ThreadId, item: ItemId },
        Providers(Vec<ProviderInfo>),
        DefaultsChanged(Box<ThreadConfig>),
        SettingsChanged(Box<Settings>),
        WorkspaceChanged { thread: ThreadId, files: Vec<FileChange> },
        UsageChanged { thread: ThreadId, usage: Usage },
        Conflicts(Vec<Conflict>),
        TerminalOutput { term: TermId, data: Vec<u8> },
        TimelineMark { thread: ThreadId, mark: u64 },
        TerminalExited { term: TermId, code: Option<i32> },
        DraftSaved { target: DraftTarget, draft: Box<Draft> },
        ThreadLive { thread: ThreadId, live: Box<ThreadLive> },
        TerminalAgent { term: TermId, agent: Option<Box<TerminalAgent>> },
        AutomationUpserted(Box<Automation>),
        AutomationRemoved(AutomationId),
        AutomationRun(Box<AutomationRun>),
        Bots(Box<BotsState>),
        GuardChanged(GuardSettings),
        Team(TeamEvent),
        ProjectConfigChanged { project: ProjectId, config: Box<ProjectConfig> },
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct Envelope {
        pub seq: u64,
        pub event: Event,
    }

    impl From<Event> for crate::wire::Event {
        fn from(event: Event) -> Self {
            use crate::wire::Event as E;
            match event {
                Event::ProjectUpserted(p) => E::ProjectUpserted(p),
                Event::ProjectRemoved(id) => E::ProjectRemoved(id),
                Event::ThreadUpserted(t) => E::ThreadUpserted(t),
                Event::ThreadRemoved(id) => E::ThreadRemoved(id),
                Event::ItemUpserted { thread, item } => E::ItemUpserted { thread, item },
                Event::ItemDelta { thread, item, delta } => E::ItemDelta { thread, item, delta },
                Event::ItemRemoved { thread, item } => E::ItemRemoved { thread, item },
                Event::Providers(list) => E::Providers(list),
                Event::DefaultsChanged(c) => E::DefaultsChanged(c),
                Event::SettingsChanged(s) => E::SettingsChanged(Box::new((*s).into())),
                Event::WorkspaceChanged { thread, files } => E::WorkspaceChanged { thread, files },
                Event::UsageChanged { thread, usage } => E::UsageChanged { thread, usage },
                Event::Conflicts(c) => E::Conflicts(c),
                Event::TerminalOutput { term, data } => E::TerminalOutput { term, data },
                Event::TimelineMark { thread, mark } => E::TimelineMark { thread, mark },
                Event::TerminalExited { term, code } => E::TerminalExited { term, code },
                Event::DraftSaved { target, draft } => E::DraftSaved { target, draft },
                Event::ThreadLive { thread, live } => E::ThreadLive { thread, live },
                Event::TerminalAgent { term, agent } => E::TerminalAgent { term, agent },
                Event::AutomationUpserted(a) => E::AutomationUpserted(Box::new((*a).into())),
                Event::AutomationRemoved(id) => E::AutomationRemoved(id),
                Event::AutomationRun(r) => E::AutomationRun(r),
                Event::Bots(b) => E::Bots(b),
                Event::GuardChanged(g) => E::GuardChanged(g),
                Event::Team(t) => E::Team(t),
                Event::ProjectConfigChanged { project, config } => E::ProjectConfigChanged { project, config },
            }
        }
    }
}

/// Version 7: before an automation kept the base branch of its runs'
/// worktrees (`AutomationSpec::base_branch`). Every other logged type is
/// the current one.
pub mod v7 {
    use super::*;
    use crate::automation::{AutomationState, Limits, OnFinish, PreChecks, RunTarget, Trigger};
    use crate::bots::BotsState;
    use crate::guard::GuardSettings;
    use crate::settings::Settings;
    use crate::status::{TerminalAgent, ThreadLive};
    use crate::usage::QuotaBoard;
    use crate::teams::TeamEvent;
    use crate::workspace::{GitSummary, ProjectConfig, ProjectDefaults, ProjectSetup, TargetRun, WorkspaceRoot};

    #[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct AutomationSpec {
        pub name: String,
        pub project: Option<ProjectId>,
        pub target: RunTarget,
        pub config: ThreadConfig,
        pub prompt: String,
        pub triggers: Vec<Trigger>,
        pub checks: PreChecks,
        pub limits: Limits,
        pub on_finish: OnFinish,
        pub recipe: String,
    }

    impl From<AutomationSpec> for crate::automation::AutomationSpec {
        fn from(s: AutomationSpec) -> Self {
            crate::automation::AutomationSpec {
                name: s.name,
                project: s.project,
                target: s.target,
                config: s.config,
                prompt: s.prompt,
                triggers: s.triggers,
                checks: s.checks,
                limits: s.limits,
                on_finish: s.on_finish,
                recipe: s.recipe,
                // Runs keep starting from the project's base branch.
                base_branch: String::new(),
            }
        }
    }

    #[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct Automation {
        pub id: AutomationId,
        pub spec: AutomationSpec,
        pub paused: bool,
        pub state: AutomationState,
        pub created_ms: u64,
        pub updated_ms: u64,
    }

    impl From<Automation> for crate::automation::Automation {
        fn from(a: Automation) -> Self {
            crate::automation::Automation {
                id: a.id,
                spec: a.spec.into(),
                paused: a.paused,
                state: a.state,
                created_ms: a.created_ms,
                updated_ms: a.updated_ms,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub enum Event {
        ProjectUpserted(Box<Project>),
        ProjectRemoved(ProjectId),
        ThreadUpserted(Box<Thread>),
        ThreadRemoved(ThreadId),
        ItemUpserted { thread: ThreadId, item: Box<Item> },
        ItemDelta { thread: ThreadId, item: ItemId, delta: Delta },
        ItemRemoved { thread: ThreadId, item: ItemId },
        Providers(Vec<ProviderInfo>),
        DefaultsChanged(Box<ThreadConfig>),
        SettingsChanged(Box<Settings>),
        WorkspaceChanged { thread: ThreadId, files: Vec<FileChange> },
        UsageChanged { thread: ThreadId, usage: Usage },
        Conflicts(Vec<Conflict>),
        TerminalOutput { term: TermId, data: Vec<u8> },
        TimelineMark { thread: ThreadId, mark: u64 },
        TerminalExited { term: TermId, code: Option<i32> },
        DraftSaved { target: DraftTarget, draft: Box<Draft> },
        ThreadLive { thread: ThreadId, live: Box<ThreadLive> },
        TerminalAgent { term: TermId, agent: Option<Box<TerminalAgent>> },
        AutomationUpserted(Box<Automation>),
        AutomationRemoved(AutomationId),
        AutomationRun(Box<crate::automation::AutomationRun>),
        Bots(Box<BotsState>),
        GuardChanged(GuardSettings),
        Team(TeamEvent),
        ProjectConfigChanged { project: ProjectId, config: Box<ProjectConfig> },
        GitStatus { root: WorkspaceRoot, status: Box<GitSummary> },
        RunChanged(Box<TargetRun>),
        Quota(Box<QuotaBoard>),
        TerminalSleep { term: TermId, sleeping: bool },
        Plugins(Box<crate::plugin::PluginsState>),
        PluginStorage { plugin: String, storage: String },
        PluginNotice { plugin: String, title: String, body: String },
        ProvidersState(Box<crate::provider::ProvidersState>),
        ProjectAccess { project: ProjectId, access: Option<Access> },
        CloneProgress(Box<crate::workspace::CloneState>),
        TerminalProcess { term: TermId, name: String },
        Threads(Box<crate::threads::ThreadsState>),
        WebhookDelivery(Box<crate::automation::WebhookDelivery>),
        WorkflowRun(Box<crate::workflow::WorkflowRun>),
        WorkflowDefs(Vec<crate::workflow::WorkflowDef>),
        ProjectSetup { project: ProjectId, setup: Box<ProjectSetup> },
        ProjectDefaults(Box<ProjectDefaults>),
        AgentPrefs(Box<crate::agent_prefs::AgentPrefsState>),
        WatchedThreads(Vec<ThreadId>),
    }

    #[derive(Clone, Debug, PartialEq, Encode, Decode)]
    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct Envelope {
        pub seq: u64,
        pub event: Event,
    }

    impl From<Event> for crate::wire::Event {
        fn from(event: Event) -> Self {
            use crate::wire::Event as E;
            match event {
                Event::ProjectUpserted(p) => E::ProjectUpserted(p),
                Event::ProjectRemoved(id) => E::ProjectRemoved(id),
                Event::ThreadUpserted(t) => E::ThreadUpserted(t),
                Event::ThreadRemoved(id) => E::ThreadRemoved(id),
                Event::ItemUpserted { thread, item } => E::ItemUpserted { thread, item },
                Event::ItemDelta { thread, item, delta } => E::ItemDelta { thread, item, delta },
                Event::ItemRemoved { thread, item } => E::ItemRemoved { thread, item },
                Event::Providers(list) => E::Providers(list),
                Event::DefaultsChanged(c) => E::DefaultsChanged(c),
                Event::SettingsChanged(s) => E::SettingsChanged(s),
                Event::WorkspaceChanged { thread, files } => E::WorkspaceChanged { thread, files },
                Event::UsageChanged { thread, usage } => E::UsageChanged { thread, usage },
                Event::Conflicts(c) => E::Conflicts(c),
                Event::TerminalOutput { term, data } => E::TerminalOutput { term, data },
                Event::TimelineMark { thread, mark } => E::TimelineMark { thread, mark },
                Event::TerminalExited { term, code } => E::TerminalExited { term, code },
                Event::DraftSaved { target, draft } => E::DraftSaved { target, draft },
                Event::ThreadLive { thread, live } => E::ThreadLive { thread, live },
                Event::TerminalAgent { term, agent } => E::TerminalAgent { term, agent },
                Event::AutomationUpserted(a) => E::AutomationUpserted(Box::new((*a).into())),
                Event::AutomationRemoved(id) => E::AutomationRemoved(id),
                Event::AutomationRun(r) => E::AutomationRun(r),
                Event::Bots(b) => E::Bots(b),
                Event::GuardChanged(g) => E::GuardChanged(g),
                Event::Team(t) => E::Team(t),
                Event::ProjectConfigChanged { project, config } => E::ProjectConfigChanged { project, config },
                Event::GitStatus { root, status } => E::GitStatus { root, status },
                Event::RunChanged(r) => E::RunChanged(r),
                Event::Quota(q) => E::Quota(q),
                Event::TerminalSleep { term, sleeping } => E::TerminalSleep { term, sleeping },
                Event::Plugins(p) => E::Plugins(p),
                Event::PluginStorage { plugin, storage } => E::PluginStorage { plugin, storage },
                Event::PluginNotice { plugin, title, body } => E::PluginNotice { plugin, title, body },
                Event::ProvidersState(p) => E::ProvidersState(p),
                Event::ProjectAccess { project, access } => E::ProjectAccess { project, access },
                Event::CloneProgress(c) => E::CloneProgress(c),
                Event::TerminalProcess { term, name } => E::TerminalProcess { term, name },
                Event::Threads(t) => E::Threads(t),
                Event::WebhookDelivery(d) => E::WebhookDelivery(d),
                Event::WorkflowRun(r) => E::WorkflowRun(r),
                Event::WorkflowDefs(d) => E::WorkflowDefs(d),
                Event::ProjectSetup { project, setup } => E::ProjectSetup { project, setup },
                Event::ProjectDefaults(d) => E::ProjectDefaults(d),
                Event::AgentPrefs(p) => E::AgentPrefs(p),
                Event::WatchedThreads(t) => E::WatchedThreads(t),
            }
        }
    }
}

/// The current schema version of the meta log and timeline logs: 8, which
/// added the base branch of an automation's worktrees
/// (`AutomationSpec::base_branch`). 7 added the chat, activity, storage,
/// new project and labs settings.
pub const META_VERSION: u32 = 8;

/// The last schema written in `bitcode`.
pub const LAST_BITCODE_VERSION: u32 = 4;

/// Decodes one meta-log envelope written at schema `version`.
///
/// A version 1 record that does not decode is skipped rather than treated
/// as corruption (its frame checksum already passed): the first logs also
/// recorded `TerminalExited`, whose variant index later moved, and those
/// records carry nothing the store keeps.
pub fn decode_envelope(version: u32, payload: &[u8]) -> Result<Envelope, FrameError> {
    match version {
        1 => match bitcode::decode::<v1::Envelope>(payload) {
            Ok(old) => Ok(Envelope { seq: old.seq, event: old.event.into() }),
            Err(_) => Ok(Envelope { seq: 0, event: Event::Providers(Vec::new()) }),
        },
        2 => crate::codec::bitcode_decode::<v2::Envelope>(payload).map(|old| Envelope { seq: old.seq, event: old.event.into() }),
        3 => crate::codec::bitcode_decode::<v3::Envelope>(payload).map(|old| Envelope { seq: old.seq, event: old.event.into() }),
        LAST_BITCODE_VERSION => {
            crate::codec::bitcode_decode::<v5::Envelope>(payload).map(|old| Envelope { seq: old.seq, event: old.event.into() })
        }
        5 => crate::codec::decode::<v5::Envelope>(payload).map(|old| Envelope { seq: old.seq, event: old.event.into() }),
        6 => crate::codec::decode::<v6::Envelope>(payload).map(|old| Envelope { seq: old.seq, event: old.event.into() }),
        7 => crate::codec::decode::<v7::Envelope>(payload).map(|old| Envelope { seq: old.seq, event: old.event.into() }),
        _ => crate::codec::decode(payload),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_1_thread_decodes_with_its_provider() {
        let old = v1::Envelope {
            seq: 4,
            event: v1::Event::ThreadUpserted(v1::Thread {
                id: ThreadId(7),
                project: None,
                title: "Old".into(),
                config: v1::ThreadConfig {
                    provider: v1::ProviderKind::Codex,
                    model: "gpt-5".into(),
                    options: vec![],
                    mode: Mode::Plan,
                    access: Access::AutoEdit,
                },
                workspace: Workspace::default(),
                status: ThreadStatus::Idle,
                created_ms: 1,
                updated_ms: 2,
                session: Some("thr".into()),
                parent: None,
                archived: false,
                pinned: true,
                unread: false,
                usage: Usage::default(),
                turns: 3,
                queued: 0,
                pending: vec![],
                settled_ms: None,
                snoozed_until: None,
                woke: false,
            }),
        };
        let bytes = bitcode::encode(&old);
        assert!(bitcode::decode::<Envelope>(&bytes).is_err(), "the current layout cannot read version 1");
        let env = decode_envelope(1, &bytes).unwrap();
        let Event::ThreadUpserted(thread) = env.event else { panic!("{env:?}") };
        assert_eq!(thread.config.provider, ProviderKind::Codex);
        assert_eq!(thread.config.instance_id(), "codex");
        assert_eq!((thread.turns, thread.pinned, thread.config.mode), (3, true, Mode::Plan));
    }

    #[test]
    fn version_1_settings_keep_every_provider() {
        use crate::settings::EnvVar;
        let base = crate::settings::Settings::default();
        let old = v1::Envelope {
            seq: 9,
            event: v1::Event::SettingsChanged(v1::Settings {
                general: v6::GeneralSettings { confirm_delete: true },
                appearance: v3_appearance(),
                composer: base.composer.clone(),
                agents: v1::AgentSettings {
                    default_access: Access::AutoEdit,
                    providers: vec![
                        v1::ProviderSettings { kind: v1::ProviderKind::Claude, binary: "/opt/claude".into(), env: vec![] },
                        v1::ProviderSettings {
                            kind: v1::ProviderKind::Codex,
                            binary: String::new(),
                            env: vec![EnvVar::new("CODEX_HOME", "/w")],
                        },
                    ],
                },
                workspace: base.workspace.clone(),
                review: v3::ReviewSettings { split: true, collapse_files: false },
                notifications: base.notifications.clone(),
                advanced: base.advanced.clone(),
            }),
        };
        let env = decode_envelope(1, &bitcode::encode(&old)).unwrap();
        let Event::SettingsChanged(settings) = env.event else { panic!("{env:?}") };
        assert_eq!(settings.provider(ProviderKind::Claude).binary, "/opt/claude");
        assert_eq!(settings.provider(ProviderKind::Codex).env[0].value, "/w");
        assert_eq!(settings.agents.default_access, Access::AutoEdit);
    }

    #[test]
    fn a_version_7_automation_starts_from_the_projects_base_branch() {
        let old = v7::Envelope {
            seq: 3,
            event: v7::Event::AutomationUpserted(Box::new(v7::Automation {
                id: AutomationId(5),
                spec: v7::AutomationSpec { name: "Nightly".into(), prompt: "Tidy up".into(), ..Default::default() },
                paused: true,
                ..Default::default()
            })),
        };
        let bytes = crate::codec::encode(&old);
        assert!(crate::codec::decode::<Envelope>(&bytes).is_err(), "the current layout cannot read version 7");
        let env = decode_envelope(7, &bytes).unwrap();
        let Event::AutomationUpserted(a) = env.event else { panic!("{env:?}") };
        assert_eq!((a.id, a.spec.name.as_str(), a.spec.prompt.as_str(), a.paused), (AutomationId(5), "Nightly", "Tidy up", true));
        assert_eq!(a.spec.base_branch, "");
        // Other version 7 records decode as they were.
        let other = crate::codec::encode(&v7::Envelope { seq: 4, event: v7::Event::AutomationRemoved(AutomationId(5)) });
        assert!(matches!(decode_envelope(7, &other).unwrap().event, Event::AutomationRemoved(AutomationId(5))));
        // And the current version reads what it writes.
        let mut spec = crate::automation::AutomationSpec::from(v7::AutomationSpec::default());
        spec.base_branch = "release/2.0".into();
        let now = Envelope { seq: 5, event: Event::AutomationUpserted(Box::new(crate::automation::Automation { spec, ..Default::default() })) };
        let Event::AutomationUpserted(a) = decode_envelope(META_VERSION, &crate::codec::encode(&now)).unwrap().event else { panic!() };
        assert_eq!(a.spec.base_branch, "release/2.0");
    }

    fn v3_appearance() -> v3::AppearanceSettings {
        let a = crate::settings::AppearanceSettings::default();
        v3::AppearanceSettings {
            mode: a.mode,
            light_theme: a.light_theme,
            dark_theme: a.dark_theme,
            ui_scale: 125,
            code_font_size: a.code_font_size,
            chat_width: a.chat_width,
            motion: a.motion,
        }
    }

    #[test]
    fn version_3_settings_gain_the_clock_and_review_toggles_with_defaults() {
        let base = crate::settings::Settings::default();
        let old = v3::Envelope {
            seq: 3,
            event: v3::Event::SettingsChanged(v3::Settings {
                general: v6::GeneralSettings { confirm_delete: true },
                appearance: v3_appearance(),
                composer: base.composer.clone(),
                agents: base.agents.clone(),
                workspace: base.workspace.clone(),
                review: v3::ReviewSettings { split: true, collapse_files: true },
                notifications: base.notifications.clone(),
                advanced: base.advanced.clone(),
            }),
        };
        let env = decode_envelope(3, &bitcode::encode(&old)).unwrap();
        let Event::SettingsChanged(settings) = env.event else { panic!("{env:?}") };
        assert_eq!(settings.appearance.ui_scale, 125);
        assert_eq!(settings.appearance.clock, crate::settings::ClockFormat::H24);
        let r = &settings.review;
        assert_eq!((r.split, r.collapse_files, r.wrap, r.colorblind, r.hide_tests), (true, true, false, false, false));
        // Version 2 settings come through the same frozen layout.
        let v2 = v2::Envelope { seq: 4, event: v2::Event::SettingsChanged(match old.event {
            v3::Event::SettingsChanged(s) => s,
            _ => unreachable!(),
        }) };
        let env = decode_envelope(2, &bitcode::encode(&v2)).unwrap();
        assert!(matches!(env.event, Event::SettingsChanged(s) if s.review.split && s.appearance.ui_scale == 125));
    }

    /// A version 3 thread, as version 3 wrote it.
    fn v3_thread(id: u64, title: &str, pending: Vec<v3::PendingRequest>) -> v3::Thread {
        let t = Thread::default();
        v3::Thread {
            id: ThreadId(id),
            project: None,
            title: title.into(),
            config: t.config,
            workspace: t.workspace,
            status: t.status,
            created_ms: 0,
            updated_ms: 0,
            session: None,
            parent: None,
            archived: false,
            pinned: false,
            unread: false,
            usage: t.usage,
            turns: 2,
            queued: 0,
            pending,
            settled_ms: None,
            snoozed_until: None,
            woke: false,
        }
    }

    fn v3_question(id: u64) -> v3::AgentRequest {
        v3::AgentRequest {
            id: RequestId(id),
            provider_ref: "toolu_1".into(),
            kind: v3::RequestKind::Question {
                question: "Which database?".into(),
                options: vec!["Postgres".into(), "SQLite".into()],
                multi_select: false,
            },
            resolution: None,
        }
    }

    #[test]
    fn a_version_2_log_decodes_after_drafts_were_added() {
        let old = v2::Envelope { seq: 5, event: v2::Event::ThreadUpserted(v3_thread(9, "Before drafts", vec![])) };
        let bytes = bitcode::encode(&old);
        let env = decode_envelope(2, &bytes).unwrap();
        let thread = Thread { id: ThreadId(9), title: "Before drafts".into(), turns: 2, ..Default::default() };
        assert_eq!((env.seq, env.event), (5, Event::ThreadUpserted(Box::new(thread))));
        let exited = v2::Envelope { seq: 6, event: v2::Event::TerminalExited { term: TermId(1), code: Some(0) } };
        let env = decode_envelope(2, &bitcode::encode(&exited)).unwrap();
        assert_eq!(env.event, Event::TerminalExited { term: TermId(1), code: Some(0) });
    }

    #[test]
    fn a_version_3_question_decodes_with_options_without_descriptions() {
        let pending = vec![v3::PendingRequest { item: ItemId(3), request: v3_question(4), created_ms: 7 }];
        let old = v3::Envelope { seq: 11, event: v3::Event::ThreadUpserted(v3_thread(5, "Asking", pending)) };
        let bytes = bitcode::encode(&old);
        assert!(bitcode::decode::<Envelope>(&bytes).is_err(), "the current layout cannot read version 3");
        let env = decode_envelope(3, &bytes).unwrap();
        let Event::ThreadUpserted(thread) = env.event else { panic!("{env:?}") };
        assert_eq!(thread.title, "Asking");
        let RequestKind::Question { question, options, multi_select, .. } = &thread.pending[0].request.kind else {
            panic!("{:?}", thread.pending)
        };
        assert_eq!(question, "Which database?");
        assert_eq!(options, &vec![QuestionOption::new("Postgres", ""), QuestionOption::new("SQLite", "")]);
        assert!(!multi_select);

        // Items, and the drafts version 3 introduced, come through too.
        let item = v3::Item { id: ItemId(3), turn: 1, status: ItemStatus::Done, body: v3::ItemBody::Request(v3_question(4)) };
        let old = v3::Envelope { seq: 12, event: v3::Event::ItemUpserted { thread: ThreadId(5), item } };
        let env = decode_envelope(3, &bitcode::encode(&old)).unwrap();
        let Event::ItemUpserted { item, .. } = env.event else { panic!("{env:?}") };
        assert!(matches!(item.body, ItemBody::Request(AgentRequest { kind: RequestKind::Question { ref options, .. }, .. }) if options[1].label == "SQLite"));
        let draft = Draft { text: "unsent".into(), ..Default::default() };
        let old = v3::Envelope { seq: 13, event: v3::Event::DraftSaved { target: DraftTarget::Thread(ThreadId(5)), draft: draft.clone() } };
        let env = decode_envelope(3, &bitcode::encode(&old)).unwrap();
        assert_eq!(env.event, Event::DraftSaved { target: DraftTarget::Thread(ThreadId(5)), draft: Box::new(draft) });
    }

    #[test]
    fn version_6_settings_gain_the_schema_7_sections_with_defaults() {
        let base = crate::settings::Settings::default();
        let mut appearance = base.appearance.clone();
        appearance.ui_scale = 110;
        let old = v6::Envelope {
            seq: 21,
            event: v6::Event::SettingsChanged(Box::new(v6::Settings {
                general: v6::GeneralSettings { confirm_delete: false },
                appearance,
                composer: base.composer.clone(),
                agents: base.agents.clone(),
                workspace: base.workspace.clone(),
                review: base.review.clone(),
                notifications: base.notifications.clone(),
                advanced: base.advanced.clone(),
                sessions: base.sessions.clone(),
                maintenance: base.maintenance.clone(),
            })),
        };
        let bytes = crate::codec::encode(&old);
        assert!(crate::codec::decode::<Envelope>(&bytes).is_err(), "the current layout cannot read version 6");
        let env = decode_envelope(6, &bytes).unwrap();
        let Event::SettingsChanged(s) = env.event else { panic!("{env:?}") };
        assert_eq!(s.appearance.ui_scale, 110);
        assert!(!s.general.confirm_delete);
        assert!(s.general.confirm_terminal_close, "a new confirmation starts at its default");
        assert_eq!(s.storage, crate::settings::StorageCleanup::default());
        assert_eq!(s.chat, crate::settings::ChatSettings::default());
        // Threads come through unchanged.
        let thread = Thread { id: ThreadId(3), title: "Kept".into(), ..Default::default() };
        let old = v6::Envelope { seq: 22, event: v6::Event::ThreadUpserted(Box::new(thread.clone())) };
        let env = decode_envelope(6, &crate::codec::encode(&old)).unwrap();
        assert_eq!(env.event, Event::ThreadUpserted(Box::new(thread)));
    }

    #[test]
    fn unreadable_version_1_records_are_skipped_not_fatal() {
        let env = decode_envelope(1, &[0xff, 0xff, 0xff]).unwrap();
        assert_eq!(env.event, Event::Providers(Vec::new()));
        assert!(decode_envelope(2, &[0xff, 0xff, 0xff]).is_err());
    }

    #[test]
    fn appended_item_variants_keep_old_items_readable() {
        // ItemBody gained `Handoff`; old items still decode unchanged.
        #[derive(Encode)]
        #[allow(dead_code)]
        enum OldBody {
            User(UserMessage),
            Assistant { text: String },
            Reasoning { text: String },
            Tool(ToolCall),
            Plan { steps: Vec<PlanStep> },
            Request(AgentRequest),
            Notice { level: NoticeLevel, text: String },
            TurnEnd(TurnSummary),
        }
        let bytes = bitcode::encode(&vec![OldBody::Assistant { text: "hi".into() }, OldBody::TurnEnd(TurnSummary::default())]);
        let back: Vec<ItemBody> = bitcode::decode(&bytes).unwrap();
        assert_eq!(back[0], ItemBody::Assistant { text: "hi".into() });
        assert!(matches!(back[1], ItemBody::TurnEnd(_)));
    }

    #[test]
    fn lifecycle_items_append_to_schema_6_and_round_trip() {
        // `Lifecycle` came after `Handoff`: schema 6 items written before it
        // decode unchanged (same tags), and the new rows round-trip.
        #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
        #[allow(dead_code)]
        enum Schema6Body {
            User(UserMessage),
            Assistant { text: String },
            Reasoning { text: String },
            Tool(ToolCall),
            Plan { steps: Vec<PlanStep> },
            Request(AgentRequest),
            Notice { level: NoticeLevel, text: String },
            TurnEnd(TurnSummary),
            Handoff(Handoff),
        }
        let old = crate::encode(&Schema6Body::Handoff(Handoff { from: "a".into(), to: "b".into(), ..Default::default() }));
        let back: ItemBody = crate::decode(&old).unwrap();
        assert!(matches!(back, ItemBody::Handoff(h) if h.from == "a" && h.to == "b"));
        for lifecycle in [
            Lifecycle::NewSession,
            Lifecycle::ForkedFrom { thread: ThreadId(7), title: "t".into() },
            Lifecycle::ForkedInto { thread: ThreadId(8), title: "u".into() },
            Lifecycle::Compacted { before: 27_445, after: 1_192, auto: true },
            Lifecycle::FromQueue,
        ] {
            let item = Item { id: ItemId(1), turn: 2, status: ItemStatus::Done, body: ItemBody::Lifecycle(lifecycle) };
            assert_eq!(crate::decode::<Item>(&crate::encode(&item)).unwrap(), item);
        }
    }
}

/// The forge's own files before per-host settings, more tracker accounts,
/// named text generators and per-project overrides: `integrations.bin`
/// versions 1 to 3 and `source-control.bin` version 1.
pub mod forge_files_v1 {
    use bitcode::{Decode, Encode};

    use crate::forge::{TextBackend, TextTaskKind, WritingStyle};

    #[derive(Clone, Default, PartialEq, Eq, Encode, Decode, wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct IntegrationSettings {
        pub glab_binary: String,
        pub linear_api_key: String,
        pub jira_url: String,
        pub jira_email: String,
        pub jira_api_token: String,
    }

    impl From<IntegrationSettings> for crate::forge::IntegrationSettings {
        fn from(old: IntegrationSettings) -> Self {
            Self {
                glab_binary: old.glab_binary,
                linear_api_key: old.linear_api_key,
                jira_url: old.jira_url,
                jira_email: old.jira_email,
                jira_api_token: old.jira_api_token,
                ..Default::default()
            }
        }
    }

    #[derive(Clone, Default, PartialEq, Eq, Encode, Decode, wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct TextGenSettings {
        pub backend: TextBackend,
        pub endpoint: String,
        pub api_key: String,
        pub model: String,
        pub task_models: Vec<(TextTaskKind, String)>,
        pub style: WritingStyle,
        pub instructions: String,
        pub follow_templates: bool,
    }

    #[derive(Clone, PartialEq, Eq, Encode, Decode, wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct SourceControlSettings {
        pub auto_fetch: bool,
        pub fetch_interval_secs: u32,
        pub worktrees_from_remote: bool,
        pub remove_agent_credits: bool,
        pub text: TextGenSettings,
    }

    impl From<SourceControlSettings> for crate::forge::SourceControlSettings {
        fn from(old: SourceControlSettings) -> Self {
            let t = old.text;
            Self {
                auto_fetch: old.auto_fetch,
                fetch_interval_secs: old.fetch_interval_secs,
                worktrees_from_remote: old.worktrees_from_remote,
                remove_agent_credits: old.remove_agent_credits,
                text: crate::forge::TextGenSettings {
                    backend: t.backend,
                    endpoint: t.endpoint,
                    api_key: t.api_key,
                    model: t.model,
                    task_models: t.task_models,
                    style: t.style,
                    instructions: t.instructions,
                    follow_templates: t.follow_templates,
                    generators: Vec::new(),
                },
                ..Default::default()
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn old_forge_files_read_into_the_new_layouts() {
            let old = IntegrationSettings { linear_api_key: "lin".into(), jira_url: "https://a.atlassian.net".into(), ..Default::default() };
            let back: IntegrationSettings = crate::decode(&crate::encode(&old)).unwrap();
            let new: crate::forge::IntegrationSettings = back.into();
            assert_eq!((new.linear_api_key.as_str(), new.jira_url.as_str()), ("lin", "https://a.atlassian.net"));
            assert!(new.hosts.is_empty());
            let old = SourceControlSettings {
                auto_fetch: false,
                fetch_interval_secs: 60,
                worktrees_from_remote: true,
                remove_agent_credits: true,
                text: TextGenSettings { model: "m".into(), ..Default::default() },
            };
            let new: crate::forge::SourceControlSettings = crate::decode::<SourceControlSettings>(&crate::encode(&old)).unwrap().into();
            assert!(!new.auto_fetch && new.remove_agent_credits && new.text.model == "m" && new.projects.is_empty());
        }
    }
}
