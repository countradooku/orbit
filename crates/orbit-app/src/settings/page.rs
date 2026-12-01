//! The settings page: GPUI Kit's `Settings` (sidebar, search, pages and
//! groups) over [`super::SettingsModel`].
//!
//! Every field reads and writes the model through closures, so the page is
//! rebuilt from the current values on each render and never holds a copy.
//! Item lists are fixed per page (no item appears or disappears with state),
//! because field state is keyed by position.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::setting::{
    NumberFieldOptions, RenderOptions, SettingField, SettingGroup, SettingItem, SettingPage, Settings as SettingsView,
};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::{ZOOM_STEPS, get, update};
use crate::actions::*;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::theme;

/// Where Settings › Projects is among the pages.
const PROJECTS_PAGE: usize = 6;

pub fn render(app: Entity<AppState>, _: &mut Window, cx: &mut App) -> impl IntoElement {
    super::providers::ensure_loaded(&app, cx);
    let view = SettingsView::new("orbit-settings");
    // Debug builds: ORBIT_DEBUG_SETTINGS_PAGE=<page>[.<group>] opens there
    // (zero-based), for screenshots and visual checks.
    let target = if cfg!(debug_assertions) { std::env::var("ORBIT_DEBUG_SETTINGS_PAGE").ok() } else { None };
    let target = target.and_then(|t| {
        let (page, group) = t.split_once('.').map_or((t.as_str(), None), |(p, g)| (p, g.parse().ok()));
        Some(gpui_kit::component::setting::SelectIndex { page_ix: page.parse().ok()?, group_ix: group })
    });
    // Opened from a project (its menu, the thread's Run control): Projects.
    let target = if crate::project::settings::take_request(cx) {
        Some(gpui_kit::component::setting::SelectIndex { page_ix: PROJECTS_PAGE, group_ix: None })
    } else if crate::hosts::page::take_request(cx) {
        Some(gpui_kit::component::setting::SelectIndex { page_ix: crate::hosts::page::PAGE, group_ix: None })
    } else if crate::voice::settings::take_request(cx) {
        Some(gpui_kit::component::setting::SelectIndex { page_ix: crate::voice::settings::PAGE, group_ix: None })
    } else if crate::plugins::page::take_request(cx) {
        Some(gpui_kit::component::setting::SelectIndex { page_ix: crate::plugins::page::PAGE, group_ix: None })
    } else if let Some(index) = crate::palette::settings::take_request(cx) {
        Some(index)
    } else {
        target
    };
    let view = match target {
        Some(index) => view.default_selected_index(index),
        None => view,
    };
    div().size_full().child(view.pages([
        general(),
        appearance(cx),
        composer(cx),
        crate::voice::settings::page(cx),
        agents(&app, cx),
        workspace(&app, cx),
        crate::project::settings::page(&app, cx),
        integrations(),
        bots(&app, cx),
        crate::usage::settings::page(&app, cx),
        notifications(),
        keyboard(),
        crate::hosts::page::page(&app, cx),
        crate::plugins::page::page(&app, cx),
        data(&app, cx),
        crate::update::settings_page(cx),
        about(cx),
    ]))
}

// ── Pages ────────────────────────────────────────────────────────────────

fn general() -> SettingPage {
    SettingPage::new("General").icon(Icon::new(IconName::Settings2)).groups([
        SettingGroup::new().title("New threads").item(
            SettingItem::new(
                "Access",
                choice(
                    Access::ALL.into_iter().filter(|a| *a != Access::Full).map(|a| (a, a.label().into())).collect(),
                    |s| s.agents.default_access,
                    |s, v| s.agents.default_access = v.for_new_thread(),
                    Access::Ask,
                ),
            )
            .description("What an agent may do without asking in a new thread. Full access is always chosen per thread.")
            .keywords(["permission", "approval", "default"]),
        ),
        SettingGroup::new().title("Confirmations").items([
            SettingItem::new(
                "Confirm before deleting a thread",
                switch(|s| s.general.confirm_delete, |s, v| s.general.confirm_delete = v, true),
            )
            .description("Deleting removes the thread’s history, checkpoints and worktree."),
            // This computer's choice (`ShellPrefs`), like the window it asks in.
            SettingItem::new(
                "Confirm before quitting while agents work",
                SettingField::switch(|cx| crate::prefs::get(cx).confirm_quit, |v, cx| crate::prefs::update(cx, |p| p.confirm_quit = v))
                    .default_value(true),
            )
            .description("Asks when quitting would stop agents that are working. Agents the background host keeps running don’t count.")
            .keywords(["quit", "close", "exit", "ctrl+q"]),
        ]),
        SettingGroup::new().title("Agent processes").items([
            SettingItem::new(
                "Stop idle agents after",
                SettingField::number_input(
                    NumberFieldOptions { min: 0., max: 24. * 60., step: 5. },
                    |cx| f64::from(get(cx).sessions.idle_minutes),
                    |v, cx| update(cx, |s| s.sessions.idle_minutes = v.clamp(0., 24. * 60.).round() as u16),
                )
                .default_value(15.),
            )
            .description(
                "Minutes without activity before an agent’s process is stopped to free memory; the next message resumes its session. Agents with a running turn, a question for you or a background subagent are never stopped. 0 keeps them running.",
            )
            .keywords(["memory", "idle", "session", "process"]),
            SettingItem::new(
                "Keep the computer awake while agents work",
                switch(|s| s.sessions.keep_awake, |s, v| s.sessions.keep_awake = v, true),
            )
            .description("The computer doesn’t go to sleep while a turn runs, and for a minute after the last one ends. The screen can still turn off.")
            .keywords(["sleep", "awake", "caffeinate", "inhibit", "power"]),
            SettingItem::new(
                "Continue turns cut off by a restart",
                switch(|s| s.sessions.resume_after_restart, |s, v| s.sessions.resume_after_restart = v, true),
            )
            .description("When Orbit restarts or updates while an agent works, the agent is asked to continue where it stopped, if Orbit is back within an hour; its queued messages follow. Otherwise, or with this off, queued messages wait until you resume them.")
            .keywords(["restart", "update", "resume", "continue", "crash"]),
        ]),
        crate::host::settings_group(),
    ])
    .groups(crate::display::settings_groups())
}

fn appearance(cx: &App) -> SettingPage {
    let zoom_keys = format!("{0}+= and {0}+- zoom too; {0}+0 resets.", super::mod_key());
    SettingPage::new("Appearance").icon(Icon::new(IconName::Palette)).groups([
        SettingGroup::new().title("Theme").items([
            SettingItem::new(
                "Appearance",
                choice(
                    vec![
                        (ColorMode::System, "Match system".into()),
                        (ColorMode::Light, "Light".into()),
                        (ColorMode::Dark, "Dark".into()),
                    ],
                    |s| s.appearance.mode,
                    |s, v| s.appearance.mode = v,
                    ColorMode::System,
                ),
            )
            .keywords(["dark mode", "light mode", "color"]),
            SettingItem::new("Light theme", theme_field(false, cx)).description("Used while the appearance is light."),
            SettingItem::new("Dark theme", theme_field(true, cx)).description("Used while the appearance is dark."),
        ]),
        SettingGroup::new().title("Text").items([
            SettingItem::new(
                "Interface size",
                choice(
                    ZOOM_STEPS.iter().map(|&z| (z, format!("{z} %").into())).collect(),
                    |s| s.appearance.ui_scale,
                    |s, v| s.appearance.ui_scale = v,
                    100,
                ),
            )
            .description(format!("Scales text, spacing and controls together. {zoom_keys}"))
            .keywords(["zoom", "font size", "scale"]),
            SettingItem::new(
                "Code font size",
                SettingField::number_input(
                    NumberFieldOptions { min: f64::from(CODE_FONT_MIN), max: f64::from(CODE_FONT_MAX), step: 1. },
                    |cx| f64::from(get(cx).appearance.code_font_size),
                    |v, cx| {
                        update(cx, |s| {
                            s.appearance.code_font_size = (v.round() as u16).clamp(CODE_FONT_MIN, CODE_FONT_MAX)
                        })
                    },
                )
                .default_value(13.),
            )
            .description("Code, diffs and command output, in pixels before zoom.")
            .keywords(["monospace", "font"]),
        ]),
        SettingGroup::new().title("Layout").item(
            SettingItem::new(
                "Chat width",
                choice(
                    vec![
                        (ChatWidth::Narrow, "Narrow".into()),
                        (ChatWidth::Comfortable, "Comfortable".into()),
                        (ChatWidth::Wide, "Wide".into()),
                        (ChatWidth::Full, "Full width".into()),
                    ],
                    |s| s.appearance.chat_width,
                    |s, v| s.appearance.chat_width = v,
                    ChatWidth::Comfortable,
                ),
            )
            .description("Width of the conversation, the inbox and the start page.")
            .keywords(["column", "reading width"]),
        ),
        SettingGroup::new().title("Time").item(
            SettingItem::new(
                "Clock",
                choice(
                    vec![(ClockFormat::H24, "24-hour (14:05)".into()), (ClockFormat::H12, "12-hour (2:05 PM)".into())],
                    |s| s.appearance.clock,
                    |s, v| s.appearance.clock = v,
                    ClockFormat::H24,
                ),
            )
            .description("How times of day are written in the timeline, the inbox and usage-limit resets.")
            .keywords(["time format", "am pm", "12 hour", "24 hour"]),
        ),
        SettingGroup::new().title("Motion").item(
            SettingItem::new(
                "Reduce motion",
                choice(
                    vec![
                        (Motion::System, "Match system".into()),
                        (Motion::Reduce, "Reduce".into()),
                        (Motion::Allow, "Allow".into()),
                    ],
                    |s| s.appearance.motion,
                    |s, v| s.appearance.motion = v,
                    Motion::System,
                ),
            )
            .description("With motion reduced, panels and dialogs appear without animating.")
            .keywords(["animation", "accessibility"]),
        ),
    ])
}

fn composer(cx: &App) -> SettingPage {
    let m = super::mod_key();
    let (_, alternate) = super::send_keys(cx);
    SettingPage::new("Composer").icon(Icon::new(Lucide::SquarePen)).group(
        SettingGroup::new().title("Sending").items([
            SettingItem::new(
                "Send with",
                choice(
                    vec![
                        (SubmitKey::Enter, "Enter".into()),
                        (SubmitKey::ModEnterMultiline, format!("{m}+Enter for several lines").into()),
                        (SubmitKey::ModEnter, format!("{m}+Enter").into()),
                    ],
                    |s| s.composer.submit,
                    |s, v| s.composer.submit = v,
                    SubmitKey::Enter,
                ),
            )
            .description(format!(
                "With Enter, Shift+Enter starts a new line. With {m}+Enter for several lines, Enter sends a one-line \
                 message; once it has several lines, Enter starts another and {m}+Enter sends. With {m}+Enter, Enter \
                 always starts a new line."
            ))
            .keywords(["submit", "enter", "newline", "keyboard", "multiline", "shift enter"]),
            SettingItem::new(
                "While an agent works",
                choice(
                    vec![(FollowUp::Queue, "Queue the message".into()), (FollowUp::Steer, "Steer the turn".into())],
                    |s| s.composer.follow_up,
                    |s, v| s.composer.follow_up = v,
                    FollowUp::Queue,
                ),
            )
            .description(format!("What sending does during a turn; {alternate} does the other."))
            .keywords(["steer", "queue", "follow-up"]),
        ]),
    )
}

fn agents(app: &Entity<AppState>, cx: &App) -> SettingPage {
    SettingPage::new("Agents")
        .icon(Icon::new(IconName::Bot))
        // ACP agents are instances (presets or configured), not one program.
        .groups(ProviderKind::ALL.into_iter().filter(|k| *k != ProviderKind::Acp).map(|kind| provider_group(app, kind, cx)))
        .group(registry_group(app))
}

/// The ACP registry: more agents to add as instances.
fn registry_group(app: &Entity<AppState>) -> SettingGroup {
    let app = app.clone();
    SettingGroup::new().title("More agents").item(
        SettingItem::new(
            "ACP registry",
            SettingField::render(move |_, _, _| {
                let app = app.clone();
                Button::new("browse-acp-registry")
                    .outline()
                    .small()
                    .icon(Icon::new(Lucide::PackagePlus))
                    .label("Browse…")
                    .on_click(move |_, window, cx| super::providers::open_registry(app.clone(), window, cx))
            }),
        )
        .description("Agents that speak the Agent Client Protocol, listed at agentclientprotocol.com. Each one you add appears in the model picker.")
        .keywords(["acp", "registry", "agent", "add", "gemini", "goose"]),
    )
}

fn provider_group(app: &Entity<AppState>, kind: ProviderKind, cx: &App) -> SettingGroup {
    let info = app.read(cx).state().provider(kind).cloned().unwrap_or_default();
    let program = match kind {
        ProviderKind::Claude => "claude",
        ProviderKind::Codex => "codex",
        ProviderKind::OpenCode => "opencode",
        ProviderKind::Pi => "pi",
        ProviderKind::Acp => "agent",
    };
    let mut facts = Vec::new();
    if let Some(version) = &info.version {
        facts.push(version.clone());
    }
    if let Some(account) = &info.account {
        facts.push(account.clone());
    }
    if info.installed {
        facts.push(format!("{} model{}", info.models.len(), if info.models.len() == 1 { "" } else { "s" }));
    }
    if let Some(message) = &info.message {
        facts.push(message.clone());
    }
    let found = match (&info.binary, info.installed) {
        (Some(path), true) => format!("Found {path}."),
        _ => "Not found on PATH or in the usual install locations.".to_owned(),
    };
    let key = |part: &str| SharedString::from(format!("agent-{program}-{part}"));
    let detected: SharedString = info.binary.clone().unwrap_or_else(|| program.to_owned()).into();
    let secrets_kept = match super::providers::state(app, cx).map(|s| s.secret_storage) {
        Some(SecretStorage::File) => "in a file only you can read (this computer has no usable keychain)",
        _ => "in the system keychain",
    };
    let app = app.clone();
    SettingGroup::new().title(kind.label()).items([
        SettingItem::new("Status", provider_status(app.clone(), kind))
            .description(if facts.is_empty() { "Checking…".to_owned() } else { facts.join(" · ") }),
        SettingItem::new(
            "Program",
            text_field(
                key("binary"),
                detected,
                false,
                move |cx| get(cx).provider(kind).binary.clone(),
                move |v, cx| update(cx, |s| s.provider_mut(kind).binary = v),
            ),
        )
        .description(format!("Path to the {program} executable. Leave empty to find it automatically. {found}"))
        .keywords(["binary", "path", "executable", "cli"]),
        SettingItem::new("Environment", env_field(key("env"), kind))
            .layout(Axis::Vertical)
            .description(
                "One NAME=value per line, added to the agent’s environment, for example a config folder, a proxy \
                 or an API base URL. Stored in plain text in Orbit’s data folder.",
            )
            .keywords(["env", "variables", "proxy", "CLAUDE_CONFIG_DIR", "CODEX_HOME"]),
        SettingItem::new("Secret variables", super::providers::secrets_field(app.clone(), kind.id(), kind.label()))
            .description(format!("Variables such as API keys, kept {secrets_kept} instead of the settings."))
            .keywords(["secret", "api key", "token", "keychain", "env"]),
        SettingItem::new("Custom models", super::providers::custom_models_field(app, kind.id()))
            .layout(Axis::Vertical)
            .description("One model id per line, for models the agent accepts but doesn’t list. They appear in the model picker.")
            .keywords(["model", "custom", "picker"]),
    ])
}

fn provider_status(app: Entity<AppState>, kind: ProviderKind) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| {
        let theme = cx.theme().clone();
        let info = app.read(cx).state().provider(kind).cloned().unwrap_or_default();
        let checking = info.message.as_deref() == Some("Checking…");
        let (label, color) = match (info.installed, info.signed_in) {
            _ if checking => ("Checking", theme.muted_foreground),
            (false, _) => ("Not found", theme.muted_foreground),
            (true, Some(false)) => ("Signed out", theme.warning),
            (true, _) => ("Ready", theme.success),
        };
        let update = super::providers::update_button(&app, kind.id(), kind.label(), cx);
        let app = app.clone();
        h_flex()
            .gap_3()
            .child(h_flex().gap_1p5().text_sm().child(div().size_2().rounded_full().bg(color)).child(label))
            .children(update)
            .child(
                Button::new(("check-provider", kind as usize))
                    .outline()
                    .small()
                    .icon(IconName::RefreshCw)
                    .label("Check again")
                    .on_click(move |_, window, cx| {
                        app.update(cx, |app, cx| app.run(Command::RefreshProviders, window, cx))
                    }),
            )
    })
}

/// Hosts and issue trackers. Stored by the engine in their own file, not
/// with these settings, so tokens never travel in the logged settings.
fn integrations() -> SettingPage {
    use crate::forge::integrations::{get as integ, update as set_integ};
    SettingPage::new("Integrations").icon(Icon::new(Lucide::Plug)).groups([
        SettingGroup::new().title("GitLab").item(
            SettingItem::new(
                "GitLab CLI program",
                text_field(
                    "glab-binary".into(),
                    "glab",
                    false,
                    |cx| integ(cx).glab_binary.clone(),
                    |v, cx| set_integ(cx, |s| s.glab_binary = v),
                ),
            )
            .description("Merge requests and GitLab issues are read with your own glab sign-in (`glab auth login`). Leave empty to use glab from PATH.")
            .keywords(["glab", "merge request", "gitlab"]),
        ),
        SettingGroup::new().title("Linear").item(
            SettingItem::new(
                "API key",
                text_field(
                    "linear-api-key".into(),
                    "lin_api_…",
                    true,
                    |cx| integ(cx).linear_api_key.clone(),
                    |v, cx| set_integ(cx, |s| s.linear_api_key = v),
                ),
            )
            .description("A personal API key from Linear › Settings › Security & access. Orbit reads the issues assigned to you and the ones you search for; it never changes them.")
            .keywords(["linear", "token", "issues"]),
        ),
        SettingGroup::new().title("Jira").items([
            SettingItem::new(
                "Site",
                text_field(
                    "jira-url".into(),
                    "https://your-team.atlassian.net",
                    false,
                    |cx| integ(cx).jira_url.clone(),
                    |v, cx| set_integ(cx, |s| s.jira_url = v),
                ),
            )
            .description("Your Jira Cloud site, or the base address of Jira Server or Data Center.")
            .keywords(["jira", "atlassian", "url"]),
            SettingItem::new(
                "Email",
                text_field(
                    "jira-email".into(),
                    "you@company.com",
                    false,
                    |cx| integ(cx).jira_email.clone(),
                    |v, cx| set_integ(cx, |s| s.jira_email = v),
                ),
            )
            .description("Your Atlassian account email, for a Jira Cloud API token. Leave empty for a Server or Data Center personal access token.")
            .keywords(["jira", "account"]),
            SettingItem::new(
                "API token",
                text_field(
                    "jira-api-token".into(),
                    "Token",
                    true,
                    |cx| integ(cx).jira_api_token.clone(),
                    |v, cx| set_integ(cx, |s| s.jira_api_token = v),
                ),
            )
            .description("Create one at id.atlassian.com › Security › API tokens (Cloud) or in Jira › Profile › Personal access tokens. Stored in Orbit’s data folder and never written to logs.")
            .keywords(["jira", "token", "pat"]),
        ]),
    ])
}

/// Chat bots and the guard list; see [`crate::bots::page`].
fn bots(app: &Entity<AppState>, cx: &mut App) -> SettingPage {
    crate::bots::page::page(app, cx)
}

fn workspace(app: &Entity<AppState>, cx: &App) -> SettingPage {
    let default_root = super::data_dir(cx).join("worktrees").display().to_string();
    SettingPage::new("Workspace & Git").icon(Icon::new(Lucide::GitBranch)).groups([
        SettingGroup::new().title("Worktrees").items([
            SettingItem::new(
                "Start new threads on a worktree",
                switch(|s| s.workspace.worktree_by_default, |s, v| s.workspace.worktree_by_default = v, false),
            )
            .description("Each new thread in a project gets its own branch and folder, so parallel agents never edit the same files.")
            .keywords(["isolation", "branch"]),
            SettingItem::new(
                "Worktree folder",
                text_field(
                    "worktree-root".into(),
                    default_root.clone(),
                    false,
                    |cx| get(cx).workspace.worktree_root.clone(),
                    |v, cx| update(cx, |s| s.workspace.worktree_root = v),
                ),
            )
            .description(format!(
                "New worktrees go in <folder>/<project>/<branch>. Leave empty for {default_root}. Existing worktrees stay where they are."
            ))
            .keywords(["location", "path", "disk"]),
        ]),
        SettingGroup::new()
            .title("Worktree cleanup")
            .description(
                "When Orbit removes a thread’s worktree by itself. Its branch stays if it has commits the base branch doesn’t, and the thread makes the folder again on its next message.",
            )
            .items([
                SettingItem::new(
                    "With its thread",
                    switch(|s| s.maintenance.worktrees.with_thread, |s, v| s.maintenance.worktrees.with_thread = v, true),
                )
                .description("Archiving or deleting a thread removes its worktree, unless another thread works in it or it has uncommitted changes. The delete dialog can remove one with changes too.")
                .keywords(["archive", "delete", "cleanup", "disk"]),
                SettingItem::new(
                    "When settled",
                    switch(|s| s.maintenance.worktrees.after_settle, |s, v| s.maintenance.worktrees.after_settle = v, false),
                )
                .description("Settling a thread removes its worktree.")
                .keywords(["settle", "cleanup", "disk"]),
                SettingItem::new(
                    "Settled with no changes",
                    switch(|s| s.maintenance.worktrees.unchanged_settled, |s, v| s.maintenance.worktrees.unchanged_settled = v, true),
                )
                .description("Settled threads whose worktree holds no commits and no uncommitted changes of its own.")
                .keywords(["settle", "unchanged", "cleanup", "disk"]),
                SettingItem::new(
                    "After the branch is merged",
                    switch(|s| s.maintenance.worktrees.after_merge, |s, v| s.maintenance.worktrees.after_merge = v, true),
                )
                .description("Once every commit on the thread’s branch is in the base branch. Squash merges aren’t recognized. Never while the thread is open.")
                .keywords(["merge", "pull request", "cleanup", "disk"]),
                SettingItem::new(
                    "After days without activity",
                    SettingField::number_input(
                        NumberFieldOptions { min: 0., max: 365., step: 1. },
                        |cx| f64::from(get(cx).maintenance.worktrees.inactive_days),
                        |v, cx| update(cx, |s| s.maintenance.worktrees.inactive_days = v.clamp(0., 365.).round() as u16),
                    )
                    .default_value(0.),
                )
                .description("Days since a thread last did anything before its worktree goes. 0 never removes one for inactivity.")
                .keywords(["inactive", "stale", "age", "cleanup", "disk"]),
                crate::project::worktrees::preview_item(app.clone()),
            ]),
        SettingGroup::new().title("Review").items([
            SettingItem::new("Side-by-side diffs", switch(|s| s.review.split, |s, v| s.review.split = v, false))
                .description("Show old and new text in two columns instead of one.")
                .keywords(["split", "unified", "diff"]),
            SettingItem::new(
                "Collapse files when a review opens",
                switch(|s| s.review.collapse_files, |s, v| s.review.collapse_files = v, false),
            )
            .description("Start with every file folded to its header, to scan a large change first."),
            SettingItem::new("Wrap long lines", switch(|s| s.review.wrap, |s, v| s.review.wrap = v, false))
                .description("Fold lines wider than the diff instead of scrolling sideways.")
                .keywords(["soft wrap", "word wrap"]),
            SettingItem::new(
                "Colour-blind palette",
                switch(|s| s.review.colorblind, |s, v| s.review.colorblind = v, false),
            )
            .description("Show additions in blue and removals in orange instead of green and red.")
            .keywords(["color blind", "accessibility", "deuteranopia"]),
            SettingItem::new("Hide test files", switch(|s| s.review.hide_tests, |s, v| s.review.hide_tests = v, false))
                .description("Leave tests, specs and fixtures out of the file list.")
                .keywords(["tests", "filter"]),
        ]),
        SettingGroup::new().title("Git").items([
            SettingItem::new(
                "Git program",
                text_field(
                    "git-binary".into(),
                    "git",
                    false,
                    |cx| get(cx).advanced.git_binary.clone(),
                    |v, cx| update(cx, |s| s.advanced.git_binary = v),
                ),
            )
            .description("Leave empty to use git from PATH."),
            SettingItem::new(
                "GitHub CLI program",
                text_field(
                    "gh-binary".into(),
                    "gh",
                    false,
                    |cx| get(cx).advanced.gh_binary.clone(),
                    |v, cx| update(cx, |s| s.advanced.gh_binary = v),
                ),
            )
            .description("Used to open pull requests with your own sign-in. Leave empty to use gh from PATH.")
            .keywords(["gh", "pull request"]),
            SettingItem::new(
                "Checkpoint file limit",
                SettingField::number_input(
                    NumberFieldOptions { min: 0., max: 100_000., step: 10. },
                    |cx| f64::from(get(cx).advanced.checkpoint_file_limit_mb),
                    |v, cx| update(cx, |s| s.advanced.checkpoint_file_limit_mb = v.max(0.).round() as u32),
                )
                .default_value(50.),
            )
            .description("New untracked files larger than this many MB are left out of turn checkpoints, so a stray dataset can’t fill the disk. 0 keeps every file.")
            .keywords(["size", "large files", "MB"]),
        ]),
        crate::files::editor::settings_group(),
    ])
}

fn notifications() -> SettingPage {
    SettingPage::new("Notifications").icon(Icon::new(IconName::Bell)).group(
        SettingGroup::new()
            .title("Notifications")
            .description(
                "A toast while Orbit is in front; the system notification center, and the taskbar or Dock asking for attention, while it is in the background. Clicking one opens the thread. Nothing is shown for threads on screen, and bursts arrive as one notification.",
            )
            .items([
                SettingItem::new(
                    "Agent needs you",
                    switch(|s| s.notifications.requests, |s, v| s.notifications.requests = v, true),
                )
                .description("An approval or a question is waiting.")
                .keywords(["approval", "question", "request"]),
                SettingItem::new(
                    "Turn finished",
                    switch(|s| s.notifications.finished, |s, v| s.notifications.finished = v, true),
                )
                .description("An agent finished and its result is ready to read.")
                .keywords(["done", "completion"]),
                SettingItem::new(
                    "Turn failed",
                    switch(|s| s.notifications.failed, |s, v| s.notifications.failed = v, true),
                )
                .description("A turn failed, or an agent hit its usage limit.")
                .keywords(["error", "rate limit", "quota"]),
                SettingItem::new(
                    "Play a sound",
                    SettingField::switch(
                        |cx| crate::prefs::get(cx).sounds,
                        |v, cx| crate::prefs::update(cx, |p| p.sounds = v),
                    )
                    .default_value(true),
                )
                .description("The system alert sound when an agent needs you or fails while Orbit is in the background. Kept on this computer.")
                .keywords(["sound", "audio", "beep", "bell"]),
            ]),
    )
}

fn keyboard() -> SettingPage {
    let m = super::mod_key();
    let shortcut = |title: &'static str, action: Box<dyn Action>| {
        SettingItem::new(title, bound_key(action)).keywords(["shortcut", "keybinding"])
    };
    SettingPage::new("Keyboard").icon(Icon::new(Lucide::Keyboard)).resettable(false).groups([
        SettingGroup::new().title("Navigation").items([
            shortcut("Search and commands", Box::new(OpenPalette)),
            shortcut("New thread", Box::new(NewThread)),
            shortcut("Inbox", Box::new(GoInbox)),
            shortcut("Fleet", Box::new(GoFleet)),
            shortcut("Next thread that needs you", Box::new(NextAttention)),
            shortcut("Next thread", Box::new(NextThread)),
            shortcut("Previous thread", Box::new(PreviousThread)),
            shortcut("Add project", Box::new(AddProject)),
            shortcut("Settings", Box::new(OpenSettings)),
            shortcut("Keyboard shortcuts", Box::new(ShowShortcuts)),
        ]),
        SettingGroup::new().title("Threads").items([
            shortcut("Focus the composer", Box::new(FocusComposer)),
            shortcut("Stop the running turn", Box::new(StopTurn)),
            shortcut("Review changes", Box::new(ToggleReview)),
            shortcut("Rename", Box::new(RenameThread)),
            shortcut("Settle", Box::new(SettleThread)),
            shortcut("Pin or unpin", Box::new(PinThread)),
            shortcut("Open beside, as a tile", Box::new(OpenBeside)),
        ]),
        SettingGroup::new()
            .title("Your bindings")
            .description(format!(
                "Rules in {} win over these defaults and take effect when Orbit comes back to the front. Problems in the file are reported; the other rules still apply.",
                crate::keymap::FILE_NAME
            ))
            .item(SettingItem::new(
                "Bindings file",
                SettingField::render(|_, _, _| {
                    Button::new("edit-keybindings")
                        .small()
                        .label("Edit…")
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenKeybindings), cx))
                }),
            )),
        SettingGroup::new()
            .title("Composer")
            .description("These follow Composer › Send with.")
            .items([
                SettingItem::new("Send", composer_key(false)).keywords(["submit", "enter"]),
                SettingItem::new("Queue or steer instead", composer_key(true))
                    .description("While an agent works, does the opposite of sending.")
                    .keywords(["steer", "queue"]),
                SettingItem::new(
                    "New line",
                    SettingField::render(|_, _, cx| match get(cx).composer.submit {
                        SubmitKey::Enter | SubmitKey::ModEnterMultiline => key_chip("shift-enter"),
                        SubmitKey::ModEnter => key_chip("enter"),
                    }),
                ),
            ]),
        SettingGroup::new().title("View").items([
            shortcut("Toggle sidebar", Box::new(ToggleSidebar)),
            shortcut("Zoom in", Box::new(ZoomIn)),
            shortcut("Zoom out", Box::new(ZoomOut)),
            shortcut("Actual size", Box::new(ResetZoom)),
            shortcut("Quit", Box::new(Quit)),
        ]),
    ])
    .description(format!("Shortcuts shown as this keyboard types them. {m} is the command modifier on this platform."))
}

fn data(app: &Entity<AppState>, cx: &App) -> SettingPage {
    let dir = super::data_dir(cx);
    let (host, _) = super::connected_host(cx);
    let reveal_label = if cfg!(target_os = "windows") {
        "Show in Explorer"
    } else if cfg!(target_os = "macos") {
        "Show in Finder"
    } else {
        "Show in file manager"
    };
    let folder_note = match &host {
        Some(host) => format!("{}. Threads and worktrees live on {host}.", dir.display()),
        None => dir.display().to_string(),
    };
    SettingPage::new("Data & Privacy").icon(Icon::new(IconName::HardDrive)).resettable(false).groups([
        SettingGroup::new().title("Data").items([
            SettingItem::new(
                "Data folder",
                SettingField::render(move |_, _, _| {
                    let dir = dir.clone();
                    Button::new("reveal-data")
                        .outline()
                        .small()
                        .icon(IconName::FolderOpen)
                        .label(reveal_label)
                        .on_click(move |_, _, cx| cx.reveal_path(&dir))
                }),
            )
            .description(folder_note)
            .keywords(["location", "storage"]),
            SettingItem::new(
                "Storage used",
                SettingField::render(|_, _, cx| {
                    let text = match super::storage(cx) {
                        Some(bytes) => format_bytes(bytes),
                        None => "Measuring…".to_owned(),
                    };
                    muted_value(text, cx)
                }),
            )
            .description("Threads, attachments, checkpoints and the worktrees Orbit created.")
            .keywords(["disk", "size"]),
        ]),
        maintenance_group(app.clone()),
        SettingGroup::new().title("Privacy").items([
            SettingItem::new("Telemetry", SettingField::render(|_, _, cx| muted_value("None".to_owned(), cx)))
                .description(
                    "Orbit collects nothing about you or how you use it, and has no account. It talks only to the agent \
                     CLIs you installed, which use your own sign-in, and to git hosts through your own git and gh.",
                )
                .keywords(["analytics", "tracking", "privacy"]),
        ]),
    ])
}

/// Checkpoint pruning (`core/engine/maintenance.rs`).
fn maintenance_group(app: Entity<AppState>) -> SettingGroup {
    SettingGroup::new().title("Maintenance").items([
        SettingItem::new(
            "Prune checkpoints after",
            SettingField::number_input(
                NumberFieldOptions { min: 0., max: 3650., step: 1. },
                |cx| f64::from(get(cx).maintenance.prune_checkpoints_days),
                |v, cx| update(cx, |s| s.maintenance.prune_checkpoints_days = v.clamp(0., 3650.).round() as u16),
            )
            .default_value(30.),
        )
        .description(
            "Days after a thread is settled or archived before its turn checkpoints are pruned. Its first checkpoint and the newest ones stay, so the thread’s whole diff still opens; undoing older turns no longer can. 0 never prunes.",
        )
        .keywords(["checkpoints", "disk", "git", "refs", "cleanup"]),
        SettingItem::new(
            "Checkpoints to keep",
            SettingField::number_input(
                NumberFieldOptions { min: 0., max: 100., step: 1. },
                |cx| f64::from(get(cx).maintenance.keep_checkpoints),
                |v, cx| update(cx, |s| s.maintenance.keep_checkpoints = v.clamp(0., 100.).round() as u16),
            )
            .default_value(2.),
        )
        .description("Newest checkpoints a pruned thread keeps besides its first one.")
        .keywords(["checkpoints", "undo"]),
        SettingItem::new(
            "Prune now",
            SettingField::render(move |_, _, _| {
                let app = app.clone();
                Button::new("prune-checkpoints").outline().small().icon(IconName::Delete).label("Prune now").on_click(
                    move |_, window, cx| {
                        let task = app.update(cx, |app, cx| {
                            app.call(Command::Maintenance(MaintenanceCommand::PruneCheckpoints { all: false }), cx)
                        });
                        window
                            .spawn(cx, async move |cx| {
                                let note = match task.await {
                                    Ok(Reply::Maintenance(r)) if r.checkpoints == 0 => {
                                        Notification::info("Nothing to prune.").title("Checkpoints")
                                    }
                                    Ok(Reply::Maintenance(r)) => Notification::success(format!(
                                        "Removed {} checkpoint{} from {} thread{}.",
                                        r.checkpoints,
                                        if r.checkpoints == 1 { "" } else { "s" },
                                        r.threads,
                                        if r.threads == 1 { "" } else { "s" },
                                    ))
                                    .title("Checkpoints pruned"),
                                    Ok(_) => crate::notify::error("The engine answered something unexpected."),
                                    Err(message) => crate::notify::error(message).title("Couldn’t prune checkpoints"),
                                };
                                cx.update(|window, cx| window.push_notification(note, cx)).ok();
                            })
                            .detach();
                    },
                )
            }),
        )
        .description(
            "Prunes the threads due now, and removes checkpoints left behind by threads that no longer exist. Orbit also does the first part by itself every few hours.",
        )
        .keywords(["checkpoints", "cleanup", "disk"]),
    ])
}

fn about(cx: &App) -> SettingPage {
    let version = env!("CARGO_PKG_VERSION");
    let (host, _) = super::connected_host(cx);
    let engine = match host {
        Some(host) => format!("orbitd at {host}"),
        None => "In this app".to_owned(),
    };
    let platform = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    SettingPage::new("About").icon(Icon::new(IconName::Info)).resettable(false).groups([
        SettingGroup::new().title("Orbit").items([
            SettingItem::new("Version", copy_text("copy-version", version)),
            SettingItem::new("Protocol", static_value(format!("OWP/{PROTOCOL_VERSION}"))),
            SettingItem::new("Engine", static_value(engine)),
            SettingItem::new("Platform", static_value(platform)),
        ]),
        crate::onboarding::help_settings_group(),
    ])
}

// ── Fields ───────────────────────────────────────────────────────────────

fn switch(
    value: impl Fn(&Settings) -> bool + 'static,
    set: impl Fn(&mut Settings, bool) + 'static,
    default: bool,
) -> SettingField<bool> {
    SettingField::switch(move |cx| value(get(cx)), move |v, cx| update(cx, |s| set(s, v))).default_value(default)
}

fn position<T: PartialEq>(values: &[T], value: &T) -> usize {
    values.iter().position(|v| v == value).unwrap_or(0)
}

/// A dropdown over a small set of values, stored by position.
fn choice<T: Copy + PartialEq + 'static>(
    options: Vec<(T, SharedString)>,
    value: impl Fn(&Settings) -> T + 'static,
    set: impl Fn(&mut Settings, T) + 'static,
    default: T,
) -> SettingField<SharedString> {
    let values: Rc<Vec<T>> = Rc::new(options.iter().map(|(v, _)| *v).collect());
    let items = options.into_iter().enumerate().map(|(ix, (_, label))| (SharedString::from(ix.to_string()), label)).collect();
    let default_ix = position(&values, &default).to_string();
    let read = values.clone();
    SettingField::dropdown(
        items,
        move |cx| SharedString::from(position(&read, &value(get(cx))).to_string()),
        move |picked: SharedString, cx| {
            if let Some(&v) = picked.parse::<usize>().ok().and_then(|ix| values.get(ix)) {
                update(cx, |s| set(s, v));
            }
        },
    )
    .default_value(default_ix)
}

fn theme_field(dark: bool, cx: &App) -> SettingField<SharedString> {
    let items = theme::names(dark, cx).into_iter().map(|name| (name.clone(), name)).collect();
    let orbit = if dark { theme::ORBIT_DARK } else { theme::ORBIT_LIGHT };
    SettingField::scrollable_dropdown(
        items,
        move |cx| {
            let a = &get(cx).appearance;
            theme::resolve(if dark { &a.dark_theme } else { &a.light_theme }, dark, cx)
        },
        move |picked: SharedString, cx| {
            let name = if picked.as_ref() == orbit { String::new() } else { picked.to_string() };
            update(cx, |s| {
                if dark {
                    s.appearance.dark_theme = name;
                } else {
                    s.appearance.light_theme = name;
                }
            });
        },
    )
    .default_value(orbit)
}

struct TextFieldState {
    input: Entity<InputState>,
    _change: Subscription,
}

/// A single-line text field with a placeholder (the built-in input field
/// has none). It writes on every change and follows outside changes while
/// it is not focused.
fn text_field(
    key: SharedString,
    placeholder: impl Into<SharedString>,
    masked: bool,
    value: impl Fn(&App) -> String + 'static,
    set: impl Fn(String, &mut App) + 'static,
) -> SettingField<SharedString> {
    let placeholder: SharedString = placeholder.into();
    let set = Rc::new(set);
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let current: SharedString = value(cx).into();
        let state = window.use_keyed_state(key.clone(), cx, {
            let (set, current, placeholder) = (set.clone(), current.clone(), placeholder.clone());
            move |window, cx| {
                let input =
                    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(current).masked(masked));
                if !masked {
                    crate::voice::register_field(crate::voice::Field::input(&input), cx);
                }
                let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        set(text, cx);
                    }
                });
                TextFieldState { input, _change }
            }
        });
        let input = state.read(cx).input.clone();
        let presentation = input.read(cx).presentation();
        if !presentation.focus_handle().is_focused(window) && input.read(cx).value() != current {
            input.update(cx, |input, cx| input.set_value(current.clone(), window, cx));
        }
        if presentation.placeholder() != &placeholder {
            input.update(cx, |input, cx| input.set_placeholder(placeholder.clone(), window, cx));
        }
        Input::new(&input)
            .with_size(options.size())
            .disabled(options.is_disabled())
            .when(masked, |input| input.mask_toggle())
            .map(|input| if options.layout() == Axis::Horizontal { input.w_80() } else { input.w_full() })
    })
}

struct EnvFieldState {
    input: Entity<TextareaState>,
    _change: Subscription,
}

/// `NAME=value` lines for one provider's environment.
fn env_field(key: SharedString, kind: ProviderKind) -> SettingField<SharedString> {
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let env = get(cx).provider(kind).env;
        let state = window.use_keyed_state(key.clone(), cx, {
            let text = format_env(&env);
            move |window, cx| {
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(2, 10)
                        .placeholder("HTTPS_PROXY=http://proxy.example:8080")
                        .default_value(text)
                });
                let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let env = parse_env(&input.read(cx).value());
                        update(cx, |s| s.provider_mut(kind).env = env);
                    }
                });
                EnvFieldState { input, _change }
            }
        });
        let input = state.read(cx).input.clone();
        let focused = input.read(cx).presentation().focus_handle().is_focused(window);
        if !focused && parse_env(&input.read(cx).value()) != env {
            input.update(cx, |input, cx| input.set_value(format_env(&env), window, cx));
        }
        div()
            .w_full()
            .font_family(cx.theme().mono_font_family.clone())
            .child(Textarea::new(&input).disabled(options.is_disabled()))
    })
}

/// The key an action is bound to, read from the live keymap.
/// The keys that run `action` now, from the live keymap, so the user's own
/// bindings show here.
fn bound_key(action: Box<dyn Action>) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| match crate::ui::keycaps(action.as_ref(), cx) {
        Some(keys) => keys,
        None => muted_value("Not bound".to_owned(), cx).into_any_element(),
    })
}

fn key_chip(keys: &'static str) -> AnyElement {
    match Keystroke::parse(keys) {
        Ok(stroke) => Kbd::new(stroke).into_any_element(),
        Err(_) => div().child(keys).into_any_element(),
    }
}

/// The composer's send key, or its alternate.
fn composer_key(alternate: bool) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| match (get(cx).composer.submit, alternate) {
        (SubmitKey::Enter | SubmitKey::ModEnterMultiline, false) => key_chip("enter"),
        (SubmitKey::Enter, true) | (SubmitKey::ModEnter, false) => key_chip(platform("cmd-enter", "ctrl-enter")),
        (SubmitKey::ModEnter | SubmitKey::ModEnterMultiline, true) => {
            key_chip(platform("cmd-shift-enter", "ctrl-shift-enter"))
        }
    })
}

fn muted_value(text: String, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text)
}

fn static_value(text: String) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| muted_value(text.clone(), cx))
}

fn copy_text(id: &'static str, text: &'static str) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| {
        h_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_color(cx.theme().muted_foreground)
                    .child(text),
            )
            .child(Clipboard::new(id).value(text))
    })
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} bytes") } else { format!("{value:.1} {}", UNITS[unit]) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bytes_read_naturally() {
        assert_eq!(super::format_bytes(512), "512 bytes");
        assert_eq!(super::format_bytes(1536), "1.5 KB");
        assert_eq!(super::format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }
}
