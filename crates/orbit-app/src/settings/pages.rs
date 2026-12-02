//! The pages Settings owns that are short enough to share a file: General,
//! Chat, Composer, Notifications, Workspace & Git, Diffs, Integrations,
//! Data & Privacy and About. Pages with more to them have their own module
//! (Appearance, Agents, Keyboard, Maintenance) or live with their feature
//! (Projects, Voice, Usage, Hosts, Bots, Plugins, Updates).

use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{IconName, Sizable as _, h_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::kit::{NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage, SliderOptions};
use super::nav;
use super::{get, update};

// ── Pages ────────────────────────────────────────────────────────────────

pub(super) fn general() -> SettingPage {
    SettingPage::new(nav::GENERAL)
        .groups([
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
            SettingGroup::new().title("Sessions").items([
                SettingItem::new(
                    "Keep the computer awake while agents work",
                    switch(|s| s.sessions.keep_awake, |s, v| s.sessions.keep_awake = v, true),
                )
                .description(
                    "The computer doesn’t go to sleep while a turn runs, and for a minute after the last one ends. The screen can still turn off.",
                )
                .keywords(["sleep", "awake", "caffeinate", "inhibit", "power"]),
                SettingItem::new(
                    "Continue turns cut off by a restart",
                    switch(|s| s.sessions.resume_after_restart, |s, v| s.sessions.resume_after_restart = v, true),
                )
                .description(
                    "When Orbit restarts or updates while an agent works, the agent is asked to continue where it stopped, if Orbit is back within an hour; its queued messages follow. Otherwise, or with this off, queued messages wait until you resume them.",
                )
                .keywords(["restart", "update", "resume", "continue", "crash"]),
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
            ]),
            SettingGroup::new().title("Confirmations").items([
                SettingItem::new(
                    "Confirm before deleting a thread",
                    switch(|s| s.general.confirm_delete, |s, v| s.general.confirm_delete = v, true),
                )
                .description("Deleting removes the thread’s history, checkpoints and worktree.")
                .keywords(["delete", "remove"]),
                // This computer's choice (`ShellPrefs`), like the window it asks in.
                SettingItem::new(
                    "Confirm before quitting while agents work",
                    SettingField::switch(|cx| crate::prefs::get(cx).confirm_quit, |v, cx| crate::prefs::update(cx, |p| p.confirm_quit = v))
                        .default_value(true),
                )
                .description("Asks when quitting would stop agents that are working. Agents the background host keeps running don’t count.")
                .keywords(["quit", "close", "exit", "ctrl+q"]),
            ]),
            crate::host::settings_group(),
        ])
        .groups(crate::display::settings_groups())
        .groups(crate::url_scheme::settings_groups())
        .groups(crate::thread::browser::settings_groups())
}

pub(super) fn chat() -> SettingPage {
    SettingPage::new(nav::CHAT).groups([
        SettingGroup::new().title("Layout").item(
            SettingItem::new(
                "Chat width",
                SettingField::slider(
                    SliderOptions::new(0., (ChatWidth::ALL.len() - 1) as f64, 1.).badge(|v| width_name(width_at(v)).into()),
                    |cx| ChatWidth::ALL.iter().position(|w| *w == get(cx).appearance.chat_width).unwrap_or(1) as f64,
                    |v, cx| update(cx, |s| s.appearance.chat_width = width_at(v)),
                )
                .default_value(ChatWidth::ALL.iter().position(|w| *w == ChatWidth::default()).unwrap_or(1) as f64),
            )
            .description("Width of the conversation, the inbox and the start page.")
            .keywords(["column", "reading width", "narrow", "wide", "layout"]),
        ),
        SettingGroup::new().title("Timeline").items([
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
            SettingItem::new(
                "Name threads after their first turn",
                switch(|s| s.agents.generate_titles, |s, v| s.agents.generate_titles = v, true),
            )
            .description(
                "A short title written by one quick model call once the first turn ends. Off, a thread keeps the first line of its first message. A title you set yourself is never replaced.",
            )
            .keywords(["title", "rename", "generate", "name"]),
            // This computer's choice (`ShellPrefs`).
            SettingItem::new(
                "Wrap long lines in code blocks",
                SettingField::switch(|cx| crate::prefs::get(cx).wrap_code, |v, cx| crate::prefs::update(cx, |p| p.wrap_code = v))
                    .default_value(true),
            )
            .description(
                "Off, each line of code stays whole and the block scrolls sideways (with a trackpad, or Shift and the wheel). The wrap button on a code block changes one reply.",
            )
            .keywords(["wrap", "word wrap", "line wrap", "code block", "horizontal scroll", "long lines"]),
            // This computer's choice (`ShellPrefs`).
            SettingItem::new("Tool calls", tool_calls_field())
                .description(
                    "How much of the agent's work the timeline shows. Hide successful keeps steps that failed or still run; Zen shows only your messages, each turn's answer, and what needs you.",
                )
                .keywords(["tools", "steps", "work log", "zen", "hide", "commands", "quiet", "focus"]),
        ]),
    ])
}

/// The chat width a slider position stands for.
fn width_at(v: f64) -> ChatWidth {
    ChatWidth::ALL[(v.round().max(0.) as usize).min(ChatWidth::ALL.len() - 1)]
}

fn width_name(width: ChatWidth) -> &'static str {
    match width {
        ChatWidth::Narrow => "Narrow",
        ChatWidth::Comfortable => "Comfortable",
        ChatWidth::Wide => "Wide",
        ChatWidth::Full => "Full width",
    }
}

pub(super) fn composer(cx: &App) -> SettingPage {
    let m = super::mod_key();
    let (_, alternate) = super::send_keys(cx);
    SettingPage::new(nav::COMPOSER).group(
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
    .group(
        SettingGroup::new().title("Writing").items([
            // This computer's choice (`ShellPrefs`).
            SettingItem::new(
                "Markdown editing",
                SettingField::switch(
                    |cx| crate::prefs::get(cx).markdown_editing,
                    |v, cx| crate::prefs::update(cx, |p| p.markdown_editing = v),
                )
                .default_value(true),
            )
            .description(
                "Lists continue on a new line and nest with Tab, Backspace after a marker removes it, a code fence \
                 offers languages and closes itself, and code keeps its indent. The message stays Markdown, as the \
                 agent reads it. Off, the composer is a plain text box.",
            )
            .keywords(["markdown", "rich text", "lists", "bullets", "code block", "fence", "formatting"]),
            SettingItem::new(
                "Suggest the next prompt",
                SettingField::switch(
                    |cx| crate::prefs::get(cx).suggest_prompts,
                    |v, cx| crate::prefs::update(cx, |p| p.suggest_prompts = v),
                )
                .default_value(false),
            )
            .description(
                "After a turn, one quick model call guesses what you will ask next and shows it greyed in the \
                 empty composer. Tab uses it; typing or Escape sets it aside. It spends a little of the agent's \
                 usage after every turn.",
            )
            .keywords(["suggestion", "next prompt", "ghost text", "autocomplete", "predict"]),
        ]),
    )
}

pub(super) fn notifications() -> SettingPage {
    SettingPage::new(nav::NOTIFICATIONS).group(
        SettingGroup::new()
            .title("Notifications")
            .description(
                "A toast while Orbit is in front; the system notification center, and the taskbar or Dock asking for attention, while it is in the background. Clicking one opens the thread. Nothing is shown for threads on screen, and bursts arrive as one notification.",
            )
            .items([
                SettingItem::new("Agent needs you", switch(|s| s.notifications.requests, |s, v| s.notifications.requests = v, true))
                    .description("An approval or a question is waiting.")
                    .keywords(["approval", "question", "request"]),
                SettingItem::new("Turn finished", switch(|s| s.notifications.finished, |s, v| s.notifications.finished = v, true))
                    .description("An agent finished and its result is ready to read.")
                    .keywords(["done", "completion"]),
                SettingItem::new("Turn failed", switch(|s| s.notifications.failed, |s, v| s.notifications.failed = v, true))
                    .description("A turn failed, or an agent hit its usage limit.")
                    .keywords(["error", "rate limit", "quota"]),
                SettingItem::new(
                    "Play a sound",
                    SettingField::switch(|cx| crate::prefs::get(cx).sounds, |v, cx| crate::prefs::update(cx, |p| p.sounds = v))
                        .default_value(true),
                )
                .description("The system alert sound when an agent needs you or fails while Orbit is in the background. Kept on this computer.")
                .keywords(["sound", "audio", "beep", "bell"]),
            ]),
    )
}

pub(super) fn workspace(cx: &App) -> SettingPage {
    let default_root = super::data_dir(cx).join("worktrees").display().to_string();
    SettingPage::new(nav::WORKSPACE).groups([
        SettingGroup::new().title("Worktrees").items([
            SettingItem::new(
                "Start new threads on a worktree",
                switch(|s| s.workspace.worktree_by_default, |s, v| s.workspace.worktree_by_default = v, false),
            )
            .description("Each new thread in a project gets its own branch and folder, so parallel agents never edit the same files.")
            .keywords(["isolation", "branch"]),
            SettingItem::new(
                "Worktree folder",
                path_field(default_root.clone(), |cx| get(cx).workspace.worktree_root.clone(), |v, cx| {
                    update(cx, |s| s.workspace.worktree_root = v)
                }),
            )
            .description(format!(
                "New worktrees go in <folder>/<project>/<branch>. Leave empty for {default_root}. Existing worktrees stay where they are. Cleanup policies are under Maintenance."
            ))
            .keywords(["location", "path", "disk"]),
        ]),
        SettingGroup::new().title("Git").items([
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
            .keywords(["size", "large files", "MB", "checkpoint"]),
            SettingItem::new(
                "Git program",
                path_field("git", |cx| get(cx).advanced.git_binary.clone(), |v, cx| update(cx, |s| s.advanced.git_binary = v)),
            )
            .description("Leave empty to use git from PATH.")
            .keywords(["binary", "path", "executable"])
            .advanced(),
            SettingItem::new(
                "GitHub CLI program",
                path_field("gh", |cx| get(cx).advanced.gh_binary.clone(), |v, cx| update(cx, |s| s.advanced.gh_binary = v)),
            )
            .description("Used to open pull requests with your own sign-in. Leave empty to use gh from PATH.")
            .keywords(["gh", "pull request", "binary", "path"])
            .advanced(),
        ]),
        SettingGroup::new().title("Terminal").items([
            SettingItem::new(
                "Shell",
                path_field(default_shell(), crate::terminal_shell::current, crate::terminal_shell::set),
            )
            .description("The program new terminals start, with its arguments (fish, /bin/zsh -l, pwsh -NoLogo). It runs on the host. Leave empty for your login shell.")
            .keywords(["shell", "bash", "zsh", "fish", "powershell", "pwsh", "terminal", "program"]),
            SettingItem::new(
                "",
                SettingField::render(|_, _, cx| match crate::terminal_shell::note(cx) {
                    Some((text, error)) => div()
                        .text_sm()
                        .text_color(if error { cx.theme().danger } else { cx.theme().muted_foreground })
                        .child(text)
                        .into_any_element(),
                    None => div().into_any_element(),
                }),
            ),
        ]),
        crate::files::editor::settings_group(),
    ])
}

/// What an empty shell field means, as its placeholder.
fn default_shell() -> &'static str {
    if cfg!(windows) { "pwsh, or Windows PowerShell" } else { "Your login shell" }
}

pub(super) fn diffs() -> SettingPage {
    SettingPage::new(nav::DIFFS).groups([
        SettingGroup::new().title("Review").items([
            SettingItem::new("Side-by-side diffs", switch(|s| s.review.split, |s, v| s.review.split = v, false))
                .description("Show old and new text in two columns instead of one.")
                .keywords(["split", "unified", "diff", "layout"]),
            SettingItem::new(
                "Collapse files when a review opens",
                switch(|s| s.review.collapse_files, |s, v| s.review.collapse_files = v, false),
            )
            .description("Start with every file folded to its header, to scan a large change first.")
            .keywords(["fold", "collapse"]),
            SettingItem::new("Wrap long lines", switch(|s| s.review.wrap, |s, v| s.review.wrap = v, false))
                .description("Fold lines wider than the diff instead of scrolling sideways.")
                .keywords(["soft wrap", "word wrap"]),
            SettingItem::new("Color-blind palette", switch(|s| s.review.colorblind, |s, v| s.review.colorblind = v, false))
                .description("Show additions in blue and removals in orange instead of green and red, in every theme.")
                .keywords(["colorblind", "colour", "accessibility", "deuteranopia", "protanopia"]),
            SettingItem::new("Hide test files", switch(|s| s.review.hide_tests, |s, v| s.review.hide_tests = v, false))
                .description("Leave tests, specs and fixtures out of the file list.")
                .keywords(["tests", "filter"]),
            SettingItem::new(
                "Hide whitespace changes",
                SettingField::switch(
                    |cx| crate::prefs::get(cx).review.ignore_whitespace,
                    |v, cx| crate::prefs::update(cx, |p| p.review.ignore_whitespace = v),
                ),
            )
            .description("Start reviews without changes that only add, remove or re-indent spaces. The review’s View menu turns it off for one sheet.")
            .keywords(["whitespace", "indentation", "ignore", "-w"]),
            SettingItem::new(
                "Open the review after big turns",
                SettingField::switch(|cx| crate::prefs::get(cx).review.proactive, |v, cx| crate::prefs::update(cx, |p| p.review.proactive = v)),
            )
            .description("When a turn in the thread on screen edits 3 or more files or 50 or more lines, the review opens on that turn.")
            .keywords(["proactive", "automatic", "panel", "open"]),
        ]),
        SettingGroup::new().title("Pull requests").item(
            SettingItem::new(
                "Open pull requests in Orbit",
                SettingField::switch(|cx| crate::prefs::get(cx).review.prs_in_app, |v, cx| crate::prefs::update(cx, |p| p.review.prs_in_app = v)),
            )
            .description("A pull request link in a reply opens its page here instead of in the browser. Commit links always open in the review when the repository has the commit.")
            .keywords(["pull request", "merge request", "link", "browser"]),
        ),
    ])
}

/// Hosts and issue trackers. Stored by the engine in their own file, not
/// with these settings, so tokens never travel in the logged settings.
pub(super) fn integrations() -> SettingPage {
    use crate::forge::integrations::{get as integ, update as set_integ};
    SettingPage::new(nav::INTEGRATIONS).groups([
        SettingGroup::new().title("GitLab").item(
            SettingItem::new(
                "GitLab CLI program",
                path_field("glab", |cx| integ(cx).glab_binary.clone(), |v, cx| set_integ(cx, |s| s.glab_binary = v)),
            )
            .description("Merge requests and GitLab issues are read with your own glab sign-in (`glab auth login`). Leave empty to use glab from PATH.")
            .keywords(["glab", "merge request", "gitlab"]),
        ),
        SettingGroup::new().title("Linear").item(
            SettingItem::new(
                "API key",
                text_field("lin_api_…", true, |cx| integ(cx).linear_api_key.clone(), |v, cx| set_integ(cx, |s| s.linear_api_key = v)),
            )
            .description("A personal API key from Linear › Settings › Security & access. Orbit reads the issues assigned to you and the ones you search for; it never changes them. A 1Password reference (op://vault/item/field) works too: Orbit reads it with the op CLI when it needs it.")
            .keywords(["linear", "token", "issues"]),
        ),
        SettingGroup::new().title("Jira").items([
            SettingItem::new(
                "Site",
                text_field("https://your-team.atlassian.net", false, |cx| integ(cx).jira_url.clone(), |v, cx| {
                    set_integ(cx, |s| s.jira_url = v)
                }),
            )
            .description("Your Jira Cloud site, or the base address of Jira Server or Data Center.")
            .keywords(["jira", "atlassian", "url"]),
            SettingItem::new(
                "Email",
                text_field("you@company.com", false, |cx| integ(cx).jira_email.clone(), |v, cx| set_integ(cx, |s| s.jira_email = v)),
            )
            .description("Your Atlassian account email, for a Jira Cloud API token. Leave empty for a Server or Data Center personal access token.")
            .keywords(["jira", "account"]),
            SettingItem::new(
                "API token",
                text_field("Token", true, |cx| integ(cx).jira_api_token.clone(), |v, cx| set_integ(cx, |s| s.jira_api_token = v)),
            )
            .description("Create one at id.atlassian.com › Security › API tokens (Cloud) or in Jira › Profile › Personal access tokens. Stored in Orbit’s data folder and never written to logs; or write a 1Password reference (op://vault/item/field).")
            .keywords(["jira", "token", "pat"]),
        ]),
    ])
}

pub(super) fn data(cx: &App) -> SettingPage {
    let dir = super::data_dir(cx);
    let (host, _) = super::connected_host(cx);
    let folder_note = match &host {
        Some(host) => format!("{}. Threads and worktrees live on {host}.", dir.display()),
        None => dir.display().to_string(),
    };
    SettingPage::new(nav::DATA).resettable(false).groups([
        SettingGroup::new().title("Data").item(
            SettingItem::new("Data folder", reveal_button("reveal-data", dir))
                .description(format!("{folder_note}. How much it holds, and cleaning it up, are under Maintenance."))
                .keywords(["location", "storage", "folder"]),
        ),
        SettingGroup::new().title("Privacy").item(
            SettingItem::new("Telemetry", static_value("None".to_owned()))
                .description(
                    "Orbit collects nothing about you or how you use it, and has no account. It talks only to the agent \
                     CLIs you installed, which use your own sign-in, and to git hosts through your own git and gh.",
                )
                .keywords(["analytics", "tracking", "privacy"]),
        ),
    ])
}

pub(super) fn about(cx: &App) -> SettingPage {
    let version = env!("CARGO_PKG_VERSION");
    let (host, _) = super::connected_host(cx);
    let engine = match host {
        Some(host) => format!("orbitd at {host}"),
        None => "In this app".to_owned(),
    };
    let platform = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    SettingPage::new(nav::ABOUT).resettable(false).groups([
        SettingGroup::new().title("Orbit").items([
            SettingItem::new("Version", copy_text("copy-version", version)).keywords(["build", "release"]),
            SettingItem::new("Protocol", static_value(format!("OWP/{PROTOCOL_VERSION}"))),
            SettingItem::new("Engine", static_value(engine)),
            SettingItem::new("Platform", static_value(platform)),
        ]),
        crate::onboarding::help_settings_group(),
    ])
}

// ── Fields ───────────────────────────────────────────────────────────────

/// A switch over one settings value.
pub(super) fn switch(
    value: impl Fn(&Settings) -> bool + 'static,
    set: impl Fn(&mut Settings, bool) + 'static,
    default: bool,
) -> SettingField<bool> {
    SettingField::switch(move |cx| value(get(cx)), move |v, cx| update(cx, |s| set(s, v))).default_value(default)
}

fn position<T: PartialEq>(values: &[T], value: &T) -> usize {
    values.iter().position(|v| v == value).unwrap_or(0)
}

/// A menu over a small set of values.
pub(super) fn choice<T: Copy + PartialEq + 'static>(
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

/// A one-line text field over a string, with a placeholder.
pub(super) fn text_field(
    placeholder: impl Into<SharedString>,
    masked: bool,
    value: impl Fn(&App) -> String + 'static,
    set: impl Fn(String, &mut App) + 'static,
) -> SettingField<SharedString> {
    SettingField::text(placeholder, masked, move |cx| value(cx).into(), move |v: SharedString, cx| set(v.to_string(), cx))
}

/// A path to a program or folder, where empty means Orbit's own choice:
/// the row's reset empties it.
pub(super) fn path_field(
    placeholder: impl Into<SharedString>,
    value: impl Fn(&App) -> String + 'static,
    set: impl Fn(String, &mut App) + 'static,
) -> SettingField<SharedString> {
    text_field(placeholder, false, value, set).default_value(SharedString::default())
}

pub(super) fn muted_value(text: String, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text)
}

pub(super) fn static_value(text: String) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| muted_value(text.clone(), cx))
}

/// Shows a folder in the file manager.
pub(super) fn reveal_button(id: &'static str, dir: std::path::PathBuf) -> SettingField<SharedString> {
    SettingField::render(move |_, _, _| {
        let dir = dir.clone();
        Button::new(id)
            .outline()
            .small()
            .icon(IconName::FolderOpen)
            .label(reveal_label())
            .on_click(move |_, _, cx| cx.reveal_path(&dir))
    })
}

fn reveal_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "Show in Explorer"
    } else if cfg!(target_os = "macos") {
        "Show in Finder"
    } else {
        "Show in file manager"
    }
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

pub(super) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} bytes") } else { format!("{value:.1} {}", UNITS[unit]) }
}

/// Settings › Chat › Tool calls, over this computer's preferences.
fn tool_calls_field() -> SettingField<SharedString> {
    use crate::prefs::ToolVisibility;
    let index = |v: ToolVisibility| ToolVisibility::ALL.iter().position(|t| *t == v).unwrap_or(0);
    let items = ToolVisibility::ALL.iter().enumerate().map(|(ix, v)| (SharedString::from(ix.to_string()), v.label().into())).collect();
    SettingField::dropdown(
        items,
        move |cx| SharedString::from(index(crate::prefs::get(cx).tool_calls).to_string()),
        |picked: SharedString, cx| {
            if let Some(&v) = picked.parse::<usize>().ok().and_then(|ix| ToolVisibility::ALL.get(ix)) {
                crate::prefs::update(cx, |p| p.tool_calls = v);
            }
        },
    )
    .default_value(SharedString::from(index(ToolVisibility::default()).to_string()))
}

#[cfg(test)]
mod tests {
    use orbit_proto::ChatWidth;

    #[test]
    fn bytes_read_naturally() {
        assert_eq!(super::format_bytes(512), "512 bytes");
        assert_eq!(super::format_bytes(1536), "1.5 KB");
        assert_eq!(super::format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn the_chat_width_slider_stops_at_each_width() {
        for (ix, width) in ChatWidth::ALL.iter().enumerate() {
            assert_eq!(super::width_at(ix as f64), *width);
        }
        assert_eq!(super::width_at(-1.), ChatWidth::Narrow);
        assert_eq!(super::width_at(9.), ChatWidth::Full);
        assert_eq!(super::width_name(ChatWidth::Full), "Full width");
    }
}

