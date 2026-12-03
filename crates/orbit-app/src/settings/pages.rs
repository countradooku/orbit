//! The pages Settings owns that are short enough to share a file: General,
//! Chat, Composer, Notifications, Workspace & Git, Diffs, Integrations,
//! Data & Privacy and About. Pages with more to them have their own module
//! (Appearance, Agents, Keyboard, Maintenance) or live with their feature
//! (Projects, Voice, Usage, Hosts, Bots, Plugins, Updates).

use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{IconName, Sizable as _, h_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::t;

use super::kit::{NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage, SliderOptions};
use super::nav;
use super::{get, update};

// ── Pages ────────────────────────────────────────────────────────────────

pub(super) fn general(app: &Entity<crate::app_state::AppState>) -> SettingPage {
    SettingPage::new(nav::GENERAL)
        .groups([
            language_group(),
            SettingGroup::new().title(t!("general.group.new_threads")).items(super::agent_prefs::new_thread_items(app)).item(
                SettingItem::new(
                    t!("general.access"),
                    choice(
                        Access::ALL.into_iter().filter(|a| *a != Access::Full).map(|a| (a, a.label().into())).collect(),
                        |s| s.agents.default_access,
                        |s, v| s.agents.default_access = v.for_new_thread(),
                        Access::Ask,
                    ),
                )
                .description(t!("general.access.description"))
                .managed("agents.default_access")
                .keywords(["permission", "approval", "default"]),
            ),
            SettingGroup::new().title(t!("general.group.sessions")).items([
                SettingItem::new(
                    t!("general.keep_the_computer_awake_while_agents"),
                    switch(|s| s.sessions.keep_awake, |s, v| s.sessions.keep_awake = v, true),
                )
                .description(
                    t!("general.keep_the_computer_awake_while_agents.description"),
                )
                .managed("sessions.keep_awake")
                .keywords(["sleep", "awake", "caffeinate", "inhibit", "power"]),
                SettingItem::new(
                    t!("general.continue_turns_cut_off_by_a"),
                    switch(|s| s.sessions.resume_after_restart, |s, v| s.sessions.resume_after_restart = v, true),
                )
                .description(
                    t!("general.continue_turns_cut_off_by_a.description"),
                )
                .managed("sessions.resume_after_restart")
                .keywords(["restart", "update", "resume", "continue", "crash"]),
                SettingItem::new(
                    t!("general.stop_idle_agents_after"),
                    SettingField::number_input(
                        NumberFieldOptions { min: 0., max: 24. * 60., step: 5. },
                        |cx| f64::from(get(cx).sessions.idle_minutes),
                        |v, cx| update(cx, |s| s.sessions.idle_minutes = v.clamp(0., 24. * 60.).round() as u16),
                    )
                    .default_value(15.),
                )
                .description(
                    t!("general.stop_idle_agents_after.description"),
                )
                .managed("sessions.idle_minutes")
                .keywords(["memory", "idle", "session", "process"]),
                SettingItem::new(
                    t!("general.background_activity"),
                    choice(
                        ActivityProfile::ALL.into_iter().map(|p| (p, activity_name(p).into())).collect(),
                        |s| s.activity,
                        |s, v| s.activity = v,
                        ActivityProfile::Balanced,
                    ),
                )
                .description(
                    t!("general.background_activity.description"),
                )
                .managed("activity")
                .keywords(["battery", "power", "performance", "polling", "profile", "energy"]),
            ])
            .items(super::agent_prefs::power_items(app)),
            SettingGroup::new().title(t!("general.group.confirmations")).items([
                SettingItem::new(
                    t!("general.confirm_before_deleting_a_thread"),
                    switch(|s| s.general.confirm_delete, |s, v| s.general.confirm_delete = v, true),
                )
                .description(t!("general.confirm_before_deleting_a_thread.description"))
                .managed("general.confirm_delete")
                .keywords(["delete", "remove"]),
                SettingItem::new(
                    t!("general.confirm_before_archiving_a_thread"),
                    switch(|s| s.general.confirm_archive, |s, v| s.general.confirm_archive = v, false),
                )
                .description(t!("general.confirm_before_archiving_a_thread.description"))
                .managed("general.confirm_archive")
                .keywords(["archive", "hide"]),
                SettingItem::new(
                    t!("general.confirm_before_unpinning_a_thread"),
                    switch(|s| s.general.confirm_unpin, |s, v| s.general.confirm_unpin = v, false),
                )
                .description(t!("general.confirm_before_unpinning_a_thread.description"))
                .managed("general.confirm_unpin")
                .keywords(["pin", "unpin"]),
                SettingItem::new(
                    t!("general.confirm_before_closing_a_terminal"),
                    switch(|s| s.general.confirm_terminal_close, |s, v| s.general.confirm_terminal_close = v, true),
                )
                .description(t!("general.confirm_before_closing_a_terminal.description"))
                .managed("general.confirm_terminal_close")
                .keywords(["terminal", "close", "shell", "kill"]),
                // This computer's choice (`ShellPrefs`), like the window it asks in.
                SettingItem::new(
                    t!("general.confirm_before_quitting_while_agents_work"),
                    SettingField::switch(|cx| crate::prefs::get(cx).confirm_quit, |v, cx| crate::prefs::update(cx, |p| p.confirm_quit = v))
                        .default_value(true),
                )
                .description(t!("general.confirm_before_quitting_while_agents_work.description"))
                .keywords(["quit", "close", "exit", "ctrl+q"]),
                SettingItem::new(
                    t!("general.quit_shortcut"),
                    SettingField::dropdown(
                        crate::quit_key::QuitKey::ALL.into_iter().map(|k| (k.key().into(), k.label().into())).collect(),
                        |cx| crate::prefs::get(cx).quit_key.key().into(),
                        |v: SharedString, cx| crate::prefs::update(cx, |p| p.quit_key = crate::quit_key::QuitKey::from_key(&v)),
                    )
                    .default_value(SharedString::from(crate::quit_key::QuitKey::default().key())),
                )
                .description(if cfg!(target_os = "macos") {
                    t!("general.quit_shortcut.description_macos")
                } else {
                    t!("general.quit_shortcut.description")
                })
                .keywords(["quit", "hold", "double", "press", "ctrl+q", "cmd+q", "accident"]),
            ]),
            labs_group(),
            crate::host::settings_group(),
        ])
        .groups(crate::display::settings_groups())
        .groups(crate::url_scheme::settings_groups())
        .groups(crate::thread::browser::settings_groups())
        .groups(crate::snapshot::settings_groups())
        .group(crate::cli_install::settings_group())
}

/// The interface language: System or one Orbit has (`crate::i18n`). This
/// computer's choice, like the window it shows in.
fn language_group() -> SettingGroup {
    let system = crate::i18n::resolve("", &crate::format::system_locale()).name;
    let mut options: Vec<(SharedString, SharedString)> =
        vec![("".into(), crate::i18n::fill(t!("general.language.system"), &[("language", system)]).into())];
    options.extend(crate::i18n::LOCALES.iter().map(|l| (SharedString::from(l.code), SharedString::from(l.name))));
    SettingGroup::new().title(t!("general.group.language")).item(
        SettingItem::new(
            t!("general.language"),
            SettingField::dropdown(
                options,
                |cx| crate::prefs::get(cx).language.clone().into(),
                |v: SharedString, cx| {
                    crate::prefs::update(cx, |p| p.language = v.to_string());
                    crate::i18n::apply(&v);
                    cx.refresh_windows();
                },
            )
            .default_value(SharedString::default()),
        )
        .description(match crate::i18n::draft_note() {
            Some(note) => format!("{} {note}", t!("general.language.description")),
            None => t!("general.language.description").to_owned(),
        })
        .keywords(
            ["language", "locale", "translation", "english", "system", "draft"]
                .into_iter()
                .chain(crate::i18n::LOCALES.iter().map(|l| l.name)),
        ),
    )
}

/// Experimental features, off until switched on (T3 Code's Labs).
fn labs_group() -> SettingGroup {
    SettingGroup::new()
        .title(t!("general.group.labs"))
        .description(t!("general.group.labs.description"))
        .items([
            SettingItem::new(t!("general.workflows"), switch(|s| s.labs.workflows, |s, v| s.labs.workflows = v, false))
                .description(t!("general.workflows.description"))
                .managed("labs.workflows")
                .keywords(["labs", "experimental", "workflow", "pipeline"]),
            SettingItem::new(
                t!("general.guest_sharing"),
                switch(|s| s.labs.guest_sharing, |s, v| s.labs.guest_sharing = v, false),
            )
            .description(t!("general.guest_sharing.description"))
            .managed("labs.guest_sharing")
            .keywords(["labs", "experimental", "guest", "share", "link", "browser"]),
            SettingItem::new(
                t!("general.linked_environments"),
                switch(|s| s.labs.linked_environments, |s, v| s.labs.linked_environments = v, false),
            )
            .description(t!("general.linked_environments.description"))
            .managed("labs.linked_environments")
            .keywords(["labs", "experimental", "linked", "environment", "delegate", "continue", "machine"]),
            SettingItem::new(
                t!("general.prompt_suggestions"),
                SettingField::switch(|cx| crate::prefs::get(cx).suggest_prompts, |v, cx| crate::prefs::update(cx, |p| p.suggest_prompts = v))
                    .default_value(false),
            )
            .description(t!("general.prompt_suggestions.description"))
            .keywords(["labs", "experimental", "suggest", "next prompt", "autocomplete"]),
        ])
}

pub(super) fn chat() -> SettingPage {
    SettingPage::new(nav::CHAT).groups([
        SettingGroup::new().title(t!("chat.group.layout")).item(
            SettingItem::new(
                t!("chat.chat_width"),
                SettingField::slider(
                    SliderOptions::new(0., (ChatWidth::ALL.len() - 1) as f64, 1.).badge(|v| width_name(width_at(v)).into()),
                    |cx| ChatWidth::ALL.iter().position(|w| *w == get(cx).appearance.chat_width).unwrap_or(1) as f64,
                    |v, cx| update(cx, |s| s.appearance.chat_width = width_at(v)),
                )
                .default_value(ChatWidth::ALL.iter().position(|w| *w == ChatWidth::default()).unwrap_or(1) as f64),
            )
            .description(t!("chat.chat_width.description"))
            .keywords(["column", "reading width", "narrow", "wide", "layout"]),
        )
        .item(
            SettingItem::new(
                t!("chat.preview_width"),
                choice(
                    vec![
                        (PreviewWidth::Chat, t!("chat.preview_width.chat").into()),
                        (PreviewWidth::Wide, t!("chat.width.wide").into()),
                        (PreviewWidth::Full, t!("chat.preview_width.full").into()),
                    ],
                    |s| s.chat.preview_width,
                    |s, v| s.chat.preview_width = v,
                    PreviewWidth::Chat,
                ),
            )
            .description("How wide the preview browser opens beside a thread. Dragging its edge changes it until the setting changes.")
            .keywords(["browser", "html", "preview", "width", "page"]),
        ),
        SettingGroup::new().title(t!("chat.group.timeline")).items([
            SettingItem::new(
                t!("chat.show_replies"),
                choice(
                    vec![
                        (StreamingMode::Live, t!("chat.show_replies.live").into()),
                        (StreamingMode::Paragraph, t!("chat.show_replies.paragraph").into()),
                        (StreamingMode::Turn, t!("chat.show_replies.turn").into()),
                    ],
                    |s| s.chat.streaming,
                    |s, v| s.chat.streaming = v,
                    StreamingMode::Live,
                ),
            )
            .description(
                "How a reply appears while the agent writes it: as it arrives, each paragraph or code block once it is complete, or all at once when the agent is done. Tools and questions show as they happen in every mode.",
            )
            .managed("chat.streaming")
            .keywords(["streaming", "stream", "paragraph", "typing", "animation"]),
            SettingItem::new(t!("chat.render_math"), switch(|s| s.chat.math, |s, v| s.chat.math = v, false))
                .description(
                    "Typesets TeX in replies: $…$ and \\(…\\) in the line, $$…$$, \\[…\\] and ```math blocks on their own, with fractions, limits, roots, matrices and aligned equations laid out. Off, they show as the agent wrote them. Code is never touched.",
                )
                .managed("chat.math")
                .keywords(["latex", "katex", "tex", "math", "equations", "formula"]),
            SettingItem::new(
                t!("chat.clock"),
                choice(
                    vec![
                        (ClockFormat::Locale, t!("chat.clock.locale").into()),
                        (ClockFormat::H24, t!("chat.clock.h24").into()),
                        (ClockFormat::H12, t!("chat.clock.h12").into()),
                    ],
                    |s| s.appearance.clock,
                    |s, v| s.appearance.clock = v,
                    ClockFormat::H24,
                ),
            )
            .description(t!("chat.clock.description"))
            .keywords(["time format", "timestamp", "am pm", "12 hour", "24 hour", "locale"]),
            SettingItem::new(
                t!("chat.effort"),
                choice(
                    vec![(EffortDisplay::Word, t!("chat.effort.word").into()), (EffortDisplay::Bars, t!("chat.effort.bars").into())],
                    |s| s.chat.effort,
                    |s, v| s.chat.effort = v,
                    EffortDisplay::Word,
                ),
            )
            .description("How the composer shows a model’s reasoning effort: its name (High), or bars that rise with it (▂▄▆▁).")
            .keywords(["reasoning", "effort", "thinking", "bars"]),
            SettingItem::new(
                t!("chat.host_mark"),
                choice(
                    vec![(HostMark::Artwork, t!("chat.host_mark.artwork").into()), (HostMark::Name, t!("chat.host_mark.name").into())],
                    |s| s.chat.host_mark,
                    |s, v| s.chat.host_mark = v,
                    HostMark::Artwork,
                ),
            )
            .description("How the title bar shows which host a window drives, when it isn’t this computer: its name with a pattern and color of its own, or just its name.")
            .keywords(["environment", "host", "remote", "identify", "artwork", "badge", "server"]),
            SettingItem::new(
                t!("chat.generate_titles"),
                switch(|s| s.agents.generate_titles, |s, v| s.agents.generate_titles = v, true),
            )
            .description(
                "A short title written by one quick model call once the first turn ends. Off, a thread keeps the first line of its first message. A title you set yourself is never replaced.",
            )
            .managed("agents.generate_titles")
            .keywords(["title", "rename", "generate", "name"]),
            // This computer's choice (`ShellPrefs`).
            SettingItem::new(t!("chat.open_links"), link_target_field())
                .description(
                    "Where a web link in a reply opens: the system's browser, or the preview beside the thread. Right-click a link to open it the other way or copy it.",
                )
                .keywords(["links", "browser", "preview", "integrated browser", "open in", "url"]),
            // This computer's choice (`ShellPrefs`).
            SettingItem::new(
                t!("chat.wrap_code"),
                SettingField::switch(|cx| crate::prefs::get(cx).wrap_code, |v, cx| crate::prefs::update(cx, |p| p.wrap_code = v))
                    .default_value(true),
            )
            .description(
                "Off, each line of code stays whole and the block scrolls sideways (with a trackpad, or Shift and the wheel). The wrap button on a code block changes one reply.",
            )
            .keywords(["wrap", "word wrap", "line wrap", "code block", "horizontal scroll", "long lines"]),
            // This computer's choice (`ShellPrefs`).
            SettingItem::new(t!("chat.tool_calls"), tool_calls_field())
                .description(
                    "How much of the agent's work the timeline shows. Hide successful keeps steps that failed or still run; Zen shows only your messages, each turn's answer, and what needs you.",
                )
                .keywords(["tools", "steps", "work log", "zen", "hide", "commands", "quiet", "focus"]),
        ]
        .into_iter()
        .chain(super::thread_view::items())
        .collect::<Vec<_>>()),
    ])
}

fn activity_name(profile: ActivityProfile) -> &'static str {
    match profile {
        ActivityProfile::Balanced => "Balanced",
        ActivityProfile::Performance => "Performance",
        ActivityProfile::BatterySaver => "Battery saver",
    }
}

/// The chat width a slider position stands for.
fn width_at(v: f64) -> ChatWidth {
    ChatWidth::ALL[(v.round().max(0.) as usize).min(ChatWidth::ALL.len() - 1)]
}

fn width_name(width: ChatWidth) -> &'static str {
    match width {
        ChatWidth::Narrow => t!("chat.width.narrow"),
        ChatWidth::Comfortable => t!("chat.width.comfortable"),
        ChatWidth::Wide => t!("chat.width.wide"),
        ChatWidth::Full => t!("chat.width.full"),
    }
}

pub(super) fn composer(cx: &App) -> SettingPage {
    let m = super::mod_key();
    let (_, alternate) = super::send_keys(cx);
    SettingPage::new(nav::COMPOSER).group(
        SettingGroup::new().title(t!("composer_settings.group.sending")).items([
            SettingItem::new(
                t!("composer_settings.send_with"),
                choice(
                    vec![
                        (SubmitKey::Enter, "Enter".into()),
                        (SubmitKey::ModEnterMultiline, crate::i18n::fill(t!("composer_settings.send_with.multiline"), &[("key", &m)]).into()),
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
                t!("composer_settings.while_working"),
                choice(
                    vec![
                        (FollowUp::Queue, t!("composer_settings.while_working.queue").into()),
                        (FollowUp::Steer, t!("composer_settings.while_working.steer").into()),
                    ],
                    |s| s.composer.follow_up,
                    |s, v| s.composer.follow_up = v,
                    FollowUp::Queue,
                ),
            )
            .description(crate::i18n::fill(t!("composer_settings.while_working.description"), &[("key", &alternate)]))
            .managed("composer.follow_up")
            .keywords(["steer", "queue", "follow-up"]),
        ]),
    )
    .group(
        SettingGroup::new().title(t!("composer_settings.group.writing")).items([
            // This computer's choice (`ShellPrefs`).
            SettingItem::new(
                t!("composer_settings.markdown_editing"),
                SettingField::switch(
                    |cx| crate::prefs::get(cx).markdown_editing,
                    |v, cx| crate::prefs::update(cx, |p| p.markdown_editing = v),
                )
                .default_value(true),
            )
            .description(
                "The message is drawn as rich text: headings and bold are bold, code is tinted, and the Markdown \
                 markers stay visible but quiet, quieter away from the caret. Lists continue on a new line and nest \
                 with Tab, Backspace after a marker removes it, a code fence offers languages and closes itself, \
                 Mod+B, Mod+I, Mod+Shift+S and Mod+E style the selection, and typing a bracket or quote over it wraps \
                 it. The message stays Markdown, as the agent reads it. Off, the composer is a plain text box.",
            )
            .keywords(["markdown", "rich text", "lists", "bullets", "code block", "fence", "formatting", "bold", "italic"]),
            SettingItem::new(
                t!("composer_settings.check_spelling"),
                SettingField::switch(
                    |cx| crate::prefs::get(cx).spell_check,
                    |v, cx| crate::prefs::update(cx, |p| p.spell_check = v),
                )
                .default_value(true),
            )
            .description(
                "Underlines misspelt words in the composer, in the system's languages; right-click one for \
                 suggestions or Learn Spelling. Code, links, paths and chips are left alone.",
            )
            .keywords(["spelling", "spell check", "dictionary", "typo", "language"]),
            SettingItem::new(
                t!("composer_settings.skills_in_slash_menu"),
                SettingField::switch(
                    |cx| crate::prefs::get(cx).skills_in_slash_menu,
                    |v, cx| crate::prefs::update(cx, |p| p.skills_in_slash_menu = v),
                )
                .default_value(true),
            )
            .description(
                "The / menu lists the agent's skills beside its commands. Off, skills are listed only under $, and \
                 / keeps to commands.",
            )
            .keywords(["skills", "slash", "commands", "$", "menu"]),
            SettingItem::new(
                t!("composer_settings.suggest_next_prompt"),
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
            .title(t!("notifications.group"))
            .description(
                "A toast while Orbit is in front; the system notification center, and the taskbar or Dock asking for attention, while it is in the background. Clicking one opens the thread. Nothing is shown for threads on screen, and bursts arrive as one notification.",
            )
            .items([
                SettingItem::new(t!("notifications.needs_you"), switch(|s| s.notifications.requests, |s, v| s.notifications.requests = v, true))
                    .description(t!("notifications.needs_you.description"))
                    .managed("notifications.requests")
                    .keywords(["approval", "question", "request"]),
                SettingItem::new(t!("notifications.finished"), switch(|s| s.notifications.finished, |s, v| s.notifications.finished = v, true))
                    .description(t!("notifications.finished.description"))
                    .managed("notifications.finished")
                    .keywords(["done", "completion"]),
                SettingItem::new(t!("notifications.failed"), switch(|s| s.notifications.failed, |s, v| s.notifications.failed = v, true))
                    .description(t!("notifications.failed.description"))
                    .managed("notifications.failed")
                    .keywords(["error", "rate limit", "quota"]),
                SettingItem::new(
                    t!("notifications.play_sounds"),
                    SettingField::switch(|cx| crate::prefs::get(cx).sounds, |v, cx| crate::prefs::update(cx, |p| p.sounds = v))
                        .default_value(true),
                )
                .description("A short tone for the notes below while Orbit is in the background, one per kind so you can tell them apart by ear. Kept on this computer.")
                .keywords(["sound", "audio", "beep", "bell", "chime"]),
            ]),
    )
    .group(
        SettingGroup::new()
            .title("Sounds")
            .description("Which notes play their tone. Kept on this computer.")
            .items([
                sound_item("Agent needs you", crate::sounds::Tone::NeedsYou, "Two rising notes.", |k| &mut k.needs_you, true),
                sound_item("Turn finished", crate::sounds::Tone::Finished, "One soft chime.", |k| &mut k.finished, false),
                sound_item("Turn failed", crate::sounds::Tone::Failed, "Two falling, lower notes: not to be mistaken for the others.", |k| &mut k.failed, true),
            ]),
    )
}

/// One kind's sound switch, with a button that plays it.
fn sound_item(
    title: &'static str,
    tone: crate::sounds::Tone,
    description: &'static str,
    field: fn(&mut crate::sounds::SoundPrefs) -> &mut bool,
    default: bool,
) -> SettingItem {
    let id = SharedString::from(format!("play-sound-{title}"));
    let switch_id = SharedString::from(format!("sound-switch-{title}"));
    SettingItem::new(
        title,
        SettingField::render(move |_, _, cx| {
            let on = *field(&mut crate::prefs::get(cx).sound_kinds.clone());
            h_flex()
                .gap_2()
                .child(
                    Button::new(id.clone())
                        .ghost()
                        .xsmall()
                        .icon(IconName::Play)
                        .tooltip("Play it")
                        .on_click(move |_, window, _| {
                            if !crate::sounds::play(tone) {
                                window.play_system_bell();
                            }
                        }),
                )
                .child(
                    gpui_kit::component::switch::Switch::new(switch_id.clone()).checked(on).on_click(move |v: &bool, _, cx| {
                        let v = *v;
                        crate::prefs::update(cx, |p| *field(&mut p.sound_kinds) = v);
                    }),
                )
        }),
    )
    .description(if default { format!("{description} On by default.") } else { format!("{description} Off by default.") })
    .keywords(["sound", "audio", "tone", "chime", "alert"])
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
            .managed("workspace.worktree_by_default")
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
            .managed("workspace.worktree_root")
            .keywords(["location", "path", "disk"]),
            SettingItem::new(
                "Start worktrees from origin",
                switch(|s| s.new_projects.start_from_origin, |s, v| s.new_projects.start_from_origin = v, false),
            )
            .description("A new worktree’s branch starts from the remote’s copy of the base branch, fetched first, so it begins from what others pushed. Offline or without a remote, it starts from your local branch.")
            .managed("new_projects.start_from_origin")
            .keywords(["origin", "fetch", "remote", "base branch", "upstream"]),
        ]),
        SettingGroup::new().title("New projects").item(
            SettingItem::new(
                "Projects folder",
                path_field("~", |cx| get(cx).new_projects.base_dir.clone(), |v, cx| update(cx, |s| s.new_projects.base_dir = v)),
            )
            .description("Where New project offers to make a project. Leave empty to offer the folder your other projects are in, else your home folder.")
            .managed("new_projects.base_dir")
            .keywords(["base directory", "folder", "location", "new project", "code"]),
        ),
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
            .managed("advanced.checkpoint_file_limit_mb")
            .keywords(["size", "large files", "MB", "checkpoint"]),
            SettingItem::new(
                "Git program",
                path_field("git", |cx| get(cx).advanced.git_binary.clone(), |v, cx| update(cx, |s| s.advanced.git_binary = v)),
            )
            .description("Leave empty to use git from PATH.")
            .managed("advanced.git_binary")
            .keywords(["binary", "path", "executable"])
            .advanced(),
            SettingItem::new(
                "GitHub CLI program",
                path_field("gh", |cx| get(cx).advanced.gh_binary.clone(), |v, cx| update(cx, |s| s.advanced.gh_binary = v)),
            )
            .description("Used to open pull requests with your own sign-in. Leave empty to use gh from PATH.")
            .managed("advanced.gh_binary")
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
                .managed("review.colorblind")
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
            .description("A pull request link in a reply opens beside the thread, on the part it points at (its changes, a comment), instead of in the browser. Commit links always open in the review when the repository has the commit.")
            .keywords(["pull request", "merge request", "link", "browser"]),
        ),
    ])
}

/// Hosts and issue trackers. Stored by the engine in their own file, not
/// with these settings, so tokens never travel in the logged settings.
pub(super) fn integrations(cx: &App) -> SettingPage {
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
            .description("A personal API key from Linear › Settings › Security & access. Orbit lists and searches your issues, and comments, moves and opens them when you ask. A 1Password reference (op://vault/item/field) works too: Orbit reads it with the op CLI when it needs it.")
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
        crate::forge::project_prefs::accounts_group(TrackerKind::Linear, cx),
        crate::forge::project_prefs::accounts_group(TrackerKind::Jira, cx),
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
                     CLIs you installed, which use your own sign-in, and to git hosts through your own git and gh. \
                     Telemetry export, below, sends only to a receiver you set up.",
                )
                .keywords(["analytics", "tracking", "privacy"]),
        ),
        super::telemetry::group(),
        super::trace::group(),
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
            SettingItem::new(
                "Open source licences",
                SettingField::render(|_, _, _| {
                    Button::new("about-licences")
                        .outline()
                        .small()
                        .label("Show…")
                        .on_click(|_, window, cx| crate::diagnostics::licenses::open(window, cx))
                }),
            )
            .description("The crates Orbit is built from, with their licences and repositories.")
            .keywords(["licence", "license", "open source", "credits", "third party", "attribution"]),
            SettingItem::new("Privacy", SettingField::render(|_, _, _| div()))
                .description(crate::diagnostics::licenses::PRIVACY)
                .keywords(["privacy", "telemetry", "tracking", "data", "network"]),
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
fn link_target_field() -> SettingField<SharedString> {
    use crate::prefs::LinkTarget;
    let key = |t: LinkTarget| SharedString::from(match t {
        LinkTarget::System => "system",
        LinkTarget::Preview => "preview",
    });
    SettingField::dropdown(
        vec![(key(LinkTarget::System), "In the system browser".into()), (key(LinkTarget::Preview), "In the preview browser".into())],
        move |cx| key(crate::prefs::get(cx).link_target),
        |picked: SharedString, cx| {
            let target = if picked == "preview" { LinkTarget::Preview } else { LinkTarget::System };
            crate::prefs::update(cx, |p| p.link_target = target);
        },
    )
    .default_value(key(LinkTarget::default()))
}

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

