//! # Orbit protocol (OWP/1)
//!
//! One protocol for every hop: the in-process bus between the engine and the
//! GPUI client, the on-disk event log, and the WebSocket link to remote clients.
//!
//! * **Commands** flow client → engine, each tagged with a request id.
//! * **Events** flow engine → clients. Every durable event has a global,
//!   monotonically increasing sequence number, so a client that reconnects
//!   asks for `since: seq` and receives exactly what it missed.
//! * **Deltas** (streamed text, terminal bytes) are ephemeral: they are
//!   broadcast immediately and coalesced before they reach the log.
//!
//! Everything is encoded with `bitcode` (compact, allocation-light) and framed
//! with a length + CRC32 header so torn writes on disk are detected and
//! truncated on recovery.

pub mod access;
pub mod agent_prefs;
pub mod agent_tools;
pub mod automation;
pub mod bots;
pub mod codec;
pub mod devices;
pub mod diff;
pub mod forge;
pub mod git;
pub mod guard;
pub mod host;
pub mod ids;
pub mod legacy;
pub mod link;
pub mod mcp_app;
pub mod model;
pub mod models;
pub mod plugin;
pub mod policy;
pub mod prefs;
pub mod provider;
pub mod review;
pub mod settings;
pub mod status;
pub mod teams;
pub mod threads;
pub mod telemetry;
pub mod theme;
pub mod tunnel;
pub mod usage;
pub mod voice;
pub mod wire;
pub mod workflow;
pub mod outside;
pub mod guest;
#[cfg(feature = "json")]
pub mod workflow_info;
pub mod workspace;

pub use access::READ_ONLY_REFUSAL;
pub use agent_prefs::*;
pub use agent_tools::*;
pub use automation::*;
pub use codec::{
    Codec, FRAME_HEADER, FrameError, FrameReader, MAX_FRAME, Wire, WireConfig, bitcode_decode, decode, encode, encode_into,
    write_frame, write_raw_frame,
};
pub use devices::*;
pub use diff::{
    DiffLine, FileDiff, FileDiffKind, Hunk, LineKind, LineRanges, Span, file_patch, hunk_patch, hunks_patch, word_diff,
};
pub use bots::*;
pub use forge::*;
pub use git::*;
pub use guard::*;
pub use host::*;
pub use ids::*;
pub use mcp_app::*;
pub use model::*;
pub use models::*;
pub use plugin::*;
pub use policy::*;
pub use prefs::*;
pub use theme::*;
pub use provider::*;
pub use review::*;
pub use settings::*;
pub use status::*;
pub use teams::*;
pub use threads::*;
pub use telemetry::*;
pub use tunnel::*;
pub use usage::*;
pub use voice::*;
pub use wire::*;
pub use workflow::*;
pub use outside::*;
pub use guest::*;
pub use workspace::*;

/// Bumped on any incompatible wire change. Clients and servers refuse to talk
/// across versions instead of misreading frames.
/// Version 3 added live status evidence (`Snapshot::live`,
/// `Event::ThreadLive`, `Event::TerminalAgent`, `Command::BindTerminal`);
/// version 4, question options with descriptions and `Command::Push`;
/// version 5, automations (`Snapshot::automations`, `Event::Automation*`,
/// `Command::Automation`);
/// version 6, chat bots and the guard (`Command::Bots`, `Command::Guard`,
/// `Command::Via` and their replies and events);
/// version 7, agent teams and races (`Snapshot::teams`, `Event::Team`,
/// `Command::Team`, `Reply::Team`); version 8, server frames start with a
/// kind byte so streamed tokens and `Done` replies skip the big enums
/// (see [`link`]); version 9, payloads in wincode instead of bitcode
/// (see [`codec`]); version 10, workspaces (`Snapshot::project_configs`,
/// `git` and `runs`, `Event::ProjectConfigChanged`, `GitStatus` and
/// `RunChanged`, `Command::Workspace`, `Reply::Workspace`); version 11,
/// quota and usage (`Snapshot::quota`, `Event::Quota`, `Command::Usage`,
/// `Reply::Usage`); version 12, the background host (`Command::Host`,
/// `Reply::Host`, `Event::TerminalSleep`; see [`host`]); version 13,
/// remote hosts (`HostCommand::Ping`, `ListDir` and `Share`,
/// `HostReply::Dir` and `Share`); version 14, plugins (`Snapshot::plugins`,
/// `Event::Plugins` and `PluginStorage`, `Command::Plugin`,
/// `Reply::Plugin`; see [`plugin`]); version 15, log schema 6: the
/// session and maintenance settings (`Settings::sessions`, `maintenance`,
/// `AppearanceSettings::terminal_font_size`), side chats and links on
/// threads (`Thread::side`, `links`), question headers and option
/// previews, choices offered with a request (`AgentRequest::choices`),
/// and `Command::Maintenance` with `Reply::Maintenance`; version 16, git
/// actions (`Command::Git`, `Reply::Git`; see [`git`]), threads in a chosen
/// place and deletes with the worktree's fate (`Command::CreateThreadAt`,
/// `DeleteThreadWith`), worktree cleanup (`MaintenanceCommand::CleanWorktrees`,
/// `Reply::WorktreeCleanup`, `WorkspaceCommand::Worktrees`, `WorkLocally`,
/// `FindRepos`, `TryCommand`), several terminals per thread
/// (`HostCommand::NewTerminal`, `ReattachTerminal`), and thread links, PR
/// reviews, check logs and the PR watch (`ForgeCommand::Links`, `Link`,
/// `Unlink`, `Watch`, `PullRequestDiff`, `SubmitReview`, `CheckLog`,
/// `RerunChecks`, `Update`, `CheckoutHere`); version 17, batch 2 of the
/// T3 parity work: `Command::RestartSession`, `ResumeQueue`,
/// `CancelAutoResume`, `BeginThread`, `StartSideChat`, `RegenerateTitle`,
/// attachments on `EditAndResend`, `WorkspaceCommand::SearchContents`,
/// `Decision::AllowAlways`, `Cancel` and `Choose`, and `ThreadLive`'s
/// `queue_held`, `compacting`, `background` and `turn_started_ms`; version
/// 18, the provider engine: `Command::Providers` (the ACP registry, custom
/// models, secret variables, update checks and Update now),
/// `Reply::Providers` and the ephemeral `Event::ProvidersState`; version 19,
/// `Settings::sanitized` keeps a built-in agent that is switched off (as
/// `{id, kind, enabled: false}`), which an older peer would drop and so
/// switch back on; version 20, batch 4: history paging
/// (`Command::OpenThreadTail`, `ReadEarlier`, `Reply::TimelinePage`), a
/// project's own access level (`WorkspaceCommand::SetAccess`,
/// `Event::ProjectAccess`, `Snapshot::project_access`) and new projects
/// (`WorkspaceCommand::NewProject`); version 21, batch 5: the update-check
/// switch (`ProvidersCommand::SetUpdateChecks`,
/// `ProvidersState::auto_update_checks`), side chats opened empty and closed
/// (`Command::OpenSideChat`, `CloseSideChat`) and turn prompts for the review
/// picker (`Command::TurnPrompts`, `Reply::TurnPrompts`). The thread views
/// package adds Orbit's agent tools (`Command::AgentTool`,
/// `ItemBody::Delivery`, `RequestKind::Secret` and `Link`,
/// `Decision::Secret`, `Link` and `AnswerWith`) and
/// `ThreadLive::request_origins`; it leaves the number to the merge.
/// Version 35: the merge of the fourteen packages that changed the wire
/// (WP1 to WP10, WP12 to WP14, and M5's push commands
/// `HostCommand::Push` and `HostReply::Push`), one step each from 21.
/// Version 45: the merge of pass 2's ten packages that changed the wire
/// (projects, thread views, thread lifecycle and worktrees, composer,
/// sidebar, files and viewer, verify and mark, models and app shell, pull
/// requests and issues, remote and workflows), one step each from 35.
/// Version 46, the T3 pull requests and issues package: one change to
/// several pull requests (`ForgeCommand::UpdateMany`, `ForgeReply::Batch`
/// with `BatchOutcome`) and an issue linked to an existing thread
/// (`ForgeCommand::LinkIssue`).
/// Version 47, the T3 search, terminal links, providers and automations
/// package: an ACP agent's terminal sign-in (`ProvidersCommand::SignIn`,
/// `ProvidersReply::SigningIn`).
/// Version 48, the T3 file preview package (`FileBody::Text::not_utf8`)
/// and the T3 git package (`expected`, the branch the user confirmed, on
/// `GitCommand::Commit`, `Sync` and `Publish`).
/// Version 54: the merge of the six packages of the second desktop pass that
/// changed the wire, one step each from 48: pull requests beside the thread
/// (`Comment::anchor`, the fragment a comment's address names, so a link to
/// it opens on it); chat and composer (dictation on the thread's host,
/// `Command::Voice` with `VoiceCommand`, `Reply::Voice` with `VoiceReply`);
/// providers and MCP Apps (`Command::McpApp`, `Reply::McpApp`; see
/// [`mcp_app`]); automations, settings, appearance and updates (a run's base
/// branch, `AutomationSpec::base_branch` with meta log schema 8,
/// host-published themes with a background image, `Command::Theme`,
/// `Reply::Theme`, `Event::ThemesPublished`, and Tailscale serve for the
/// shared host, `ShareCommand::Serve`, `ShareStatus::serve_url`,
/// `serve_busy` and `serve_error`, with `HostReply::Share` boxed); terminal
/// observers and drag out (`HostCommand::ObserveTerminal`, allowed for a
/// read-only device with `TerminalReady`); and preview browser, SnapShot and
/// Devices (`HostCommand::Devices` and `Browser`, `HostReply::Devices` and
/// `Browser`; see [`devices`]).
/// Version 55, the missing-rows agents package: MCP sign-in from the thread
/// (`Command::McpSignIn`, `ThreadLive::mcp_sign_ins`) and account switching
/// (new `ProvidersCommand` variants `Accounts`, `SwitchAccount`,
/// `ForgetAccount` and `AddAccount`, `ProvidersReply::Accounts`).
/// Version 56, the Remote localhost tunnel package: `Command::Tunnel`,
/// `Reply::Tunnel`, `Event::TunnelData` and `Event::TunnelClosed` (see
/// [`tunnel`]).
/// Version 57, inline videos in pull request descriptions: the address a
/// host's upload plays from, read with the host's sign-in
/// (`ForgeCommand::MediaAddress`, replied with `Reply::Text`).
/// Version 58, one switch for where new worktrees start:
/// `SourceControlSettings` loses `worktrees_from_remote`, folded into
/// `NewProjectDefaults::start_from_origin`.
pub const PROTOCOL_VERSION: u16 = 58;

/// WebSocket subprotocol name negotiated during the upgrade.
pub const WS_SUBPROTOCOL: &str = "orbit.v1";
