//! Settings › Source control: background fetch, where new worktrees
//! start, agent credits on merge, the hosts Orbit found, and text
//! generation (backend, model per task with Test, writing style).
//!
//! The engine keeps these in their own file (`source-control.bin`: the API
//! key stays out of the logged settings); this global mirrors them for the
//! page, which reads through `&App` closures, and saves edits after a short
//! pause so a pasted key costs one write.

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem, SettingPage};

/// The page's name in Settings.
pub const PAGE_TITLE: &str = "Source control";

const SAVE_DELAY: Duration = Duration::from_millis(500);

/// The fetch intervals offered, in seconds.
const INTERVALS: [(u32, &str); 5] = [(15, "15 seconds"), (30, "30 seconds"), (60, "1 minute"), (300, "5 minutes"), (900, "15 minutes")];

/// A Test run: running, or what it wrote (or why it failed).
#[derive(Clone, Debug, PartialEq)]
enum Sample {
    Running,
    Wrote(String),
    Failed(String),
}

/// What a rescan found.
#[derive(Clone, Debug, PartialEq)]
enum Scan {
    Running,
    Found(Vec<DetectedHost>),
    Failed(String),
}

pub struct SourceControl {
    app: Entity<AppState>,
    current: SourceControlSettings,
    save: Option<Task<()>>,
    samples: HashMap<TextTaskKind, Sample>,
    scan: Option<Scan>,
}

impl Global for SourceControl {}

impl SourceControl {
    pub fn app(&self) -> Entity<AppState> {
        self.app.clone()
    }
}

pub fn init(app: Entity<AppState>, cx: &mut App) {
    cx.set_global(SourceControl { app, current: SourceControlSettings::default(), save: None, samples: HashMap::new(), scan: None });
    reload(cx);
}

/// Reads the engine's copy (at startup).
pub fn reload(cx: &mut App) {
    let app = cx.global::<SourceControl>().app.clone();
    let task = app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::SourceControl), cx));
    cx.spawn(async move |cx| {
        if let Ok(Reply::Forge(ForgeReply::SourceControl(settings))) = task.await {
            cx.update(|cx| {
                let model = cx.global_mut::<SourceControl>();
                // An edit made while loading wins.
                if model.save.is_none() {
                    model.current = *settings;
                }
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

pub fn get(cx: &App) -> &SourceControlSettings {
    &cx.global::<SourceControl>().current
}

pub fn update(cx: &mut App, edit: impl FnOnce(&mut SourceControlSettings)) {
    let model = cx.global_mut::<SourceControl>();
    let before = model.current.clone();
    edit(&mut model.current);
    if model.current == before {
        return;
    }
    // A different backend or model makes the samples stale.
    if model.current.text != before.text {
        model.samples.clear();
    }
    let app = model.app.clone();
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DELAY).await;
        cx.update(|cx| {
            let model = cx.global_mut::<SourceControl>();
            model.save = None;
            let settings = Box::new(model.current.clone());
            app.update(cx, |app, _| app.send(Command::Forge(ForgeCommand::SetSourceControl { settings })));
        });
    });
    cx.global_mut::<SourceControl>().save = Some(task);
    cx.refresh_windows();
}

/// Writes a sample for `task` with the settings as they are on the page.
fn test(task: TextTaskKind, cx: &mut App) {
    let model = cx.global_mut::<SourceControl>();
    if model.samples.get(&task) == Some(&Sample::Running) {
        return;
    }
    model.samples.insert(task, Sample::Running);
    let (app, settings) = (model.app.clone(), Box::new(model.current.clone()));
    let call = app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::TestTextGeneration { task, settings }), cx));
    cx.spawn(async move |cx| {
        let sample = match call.await {
            Ok(Reply::Text(text)) => Sample::Wrote(text),
            Ok(_) => Sample::Failed("Unexpected reply.".into()),
            Err(message) => Sample::Failed(message),
        };
        cx.update(|cx| {
            cx.global_mut::<SourceControl>().samples.insert(task, sample);
            cx.refresh_windows();
        });
    })
    .detach();
    cx.refresh_windows();
}

/// Detects every project's host again.
fn rescan(cx: &mut App) {
    let model = cx.global_mut::<SourceControl>();
    if model.scan == Some(Scan::Running) {
        return;
    }
    model.scan = Some(Scan::Running);
    let app = model.app.clone();
    let call = app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::RescanHosts), cx));
    cx.spawn(async move |cx| {
        let scan = match call.await {
            Ok(Reply::Forge(ForgeReply::Hosts(hosts))) => Scan::Found(hosts),
            Ok(_) => Scan::Failed("Unexpected reply.".into()),
            Err(message) => Scan::Failed(message),
        };
        cx.update(|cx| {
            cx.global_mut::<SourceControl>().scan = Some(scan);
            cx.refresh_windows();
        });
    })
    .detach();
    cx.refresh_windows();
}

// ── The page ─────────────────────────────────────────────────────────────

pub fn page(app: &Entity<AppState>, cx: &mut App) -> SettingPage {
    let text = get(cx).text.clone();
    let api = text.backend != TextBackend::Agent;
    let custom = text.style == WritingStyle::Custom;
    SettingPage::new(PAGE_TITLE).groups([
        SettingGroup::new().title("Git").items([
            SettingItem::new("Fetch automatically", switch(|s| s.auto_fetch, |s, v| s.auto_fetch = v, true))
                .description(
                    "Keep the branches of projects with open threads up to date with their remotes, so behind and ahead counts \
                     and Pull are right. Only remote branches move; your checkout never changes. Orbit asks less often while \
                     nothing changes and when a remote can’t be reached.",
                )
                .keywords(["fetch", "remote", "background", "poll"]),
            SettingItem::new("Fetch every", interval_field())
                .disabled(!get(cx).auto_fetch)
                .keywords(["fetch", "interval"]),
            SettingItem::new(
                "Start new worktrees from the remote",
                switch(|s| s.worktrees_from_remote, |s, v| s.worktrees_from_remote = v, false),
            )
            .description("Fetch the base branch first and start each new worktree from the remote’s commit instead of your local copy.")
            .keywords(["worktree", "origin", "base branch"]),
            SettingItem::new(
                "Remove agent credits when merging",
                switch(|s| s.remove_agent_credits, |s, v| s.remove_agent_credits = v, false),
            )
            .description(
                "Leave agents’ Co-Authored-By trailers and “Generated with” lines out of the merge commit Orbit makes. \
                 People’s trailers stay.",
            )
            .keywords(["co-authored-by", "credits", "merge", "squash", "trailer"]),
            super::hosts::merge_method_item(),
        ]),
        SettingGroup::new().title("Hosts").item(
            SettingItem::new("Detected hosts", SettingField::render(|_, _, cx| hosts(cx)))
                .layout(Axis::Vertical)
                .description("Where your projects’ remotes live, and whether the host’s CLI is installed and signed in.")
                .keywords(["github", "gitlab", "gh", "glab", "rescan", "detect", "sign in"]),
        ),
    ])
    .groups(host_sections(app, cx))
    .groups([
        SettingGroup::new().title("Text generation").items(
            [
                SettingItem::new("Written by", backend_field())
                    .description(
                        "Who writes commit messages, pull requests, branch names and thread titles. A coding agent uses the \
                         sign-in it already has; a model API uses your key.",
                    )
                    .keywords(["openai", "anthropic", "openrouter", "ollama", "lm studio", "llm", "model", "api"]),
                SettingItem::new(
                    "Address",
                    text_field(text.backend.default_endpoint(), false, |s| s.text.endpoint.clone(), |s, v| s.text.endpoint = v),
                )
                .description("The API’s base address. Leave empty for the default; a local server may use http://localhost.")
                .hidden(!api)
                .keywords(["endpoint", "url", "base url"]),
                SettingItem::new("API key", text_field("Key", true, |s| s.text.api_key.clone(), |s, v| s.text.api_key = v))
                    .description("Stored in Orbit’s data folder, readable only by you, and never written to logs.")
                    .hidden(!api)
                    .keywords(["token", "secret", "key"]),
                SettingItem::new(
                    "Model",
                    text_field(
                        if api { text.backend.default_model() } else { "Automatic" },
                        false,
                        |s| s.text.model.clone(),
                        |s, v| s.text.model = v,
                    ),
                )
                .description(if api {
                    "Used by every task without a model of its own."
                } else {
                    "An agent, optionally with a model, for every task without its own: codex, or claude/sonnet. Empty picks a cheap model of the thread’s agent."
                })
                .keywords(["model", "default"]),
            ]
            .into_iter()
            .chain(TextTaskKind::ALL.into_iter().map(task_item)),
        ),
        SettingGroup::new().title("Writing style").items([
            SettingItem::new("Style", style_field())
                .description("How commit messages, pull requests and branch names are written.")
                .keywords(["conventional commits", "style", "format", "convention"]),
            SettingItem::new(
                "Instructions",
                text_field("Write in British English; mention the ticket number.", false, |s| s.text.instructions.clone(), |s, v| {
                    s.text.instructions = v
                }),
            )
            .hidden(!custom)
            .keywords(["custom", "prompt", "instructions"]),
            SettingItem::new(
                "Follow pull request templates",
                switch(|s| s.text.follow_templates, |s, v| s.text.follow_templates = v, true),
            )
            .description("Fill in the repository’s pull request template when it has one.")
            .keywords(["template", "pull request", "pr"]),
        ]),
        super::hosts::generators_group(cx),
    ])
}

/// Per-host settings, adding a host, and pull request routing.
fn host_sections(app: &Entity<AppState>, cx: &App) -> Vec<SettingGroup> {
    let scan = match &cx.global::<SourceControl>().scan {
        Some(Scan::Found(hosts)) => hosts.clone(),
        _ => Vec::new(),
    };
    let mut groups = super::hosts::host_groups(&scan, cx);
    groups.push(super::hosts::add_group());
    groups.extend(super::hosts::routing_group(app, cx));
    groups
}

/// A task's own model, with Test and its last sample under it.
fn task_item(task: TextTaskKind) -> SettingItem {
    let placeholder = "Same as above";
    SettingItem::new(
        task.label(),
        SettingField::text(
            placeholder,
            false,
            move |cx| SharedString::from(get(cx).text.own_model(task).to_owned()),
            move |v: SharedString, cx| update(cx, |s| s.text.set_own_model(task, &v)),
        )
        .default_value(SharedString::default()),
    )
    .keywords(["model", "per task", "test"])
    .footer(move |_, cx| sample_row(task, cx))
}

fn sample_row(task: TextTaskKind, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let sample = cx.global::<SourceControl>().samples.get(&task).cloned();
    let running = sample == Some(Sample::Running);
    let model = get(cx).text.model_for(task);
    let (text, color) = match &sample {
        None => (format!("Uses {}.", if model.is_empty() { "the thread’s agent".to_owned() } else { model }), theme.muted_foreground),
        Some(Sample::Running) => ("Writing a sample…".to_owned(), theme.muted_foreground),
        Some(Sample::Wrote(text)) => (text.clone(), theme.foreground),
        Some(Sample::Failed(why)) => (why.clone(), theme.danger),
    };
    h_flex()
        .w_full()
        .gap_2()
        .items_start()
        .child(
            Button::new(SharedString::from(format!("test-{task:?}")))
                .xsmall()
                .outline()
                .label("Test")
                .loading(running)
                .disabled(running)
                .tooltip(format!("Write a sample of {} with these settings", task.label().to_lowercase()))
                .on_click(move |_, _, cx| test(task, cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(color)
                .when(matches!(sample, Some(Sample::Wrote(_))), |el| el.font_family(theme.mono_font_family.clone()))
                .child(text),
        )
        .into_any_element()
}

fn hosts(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let scan = cx.global::<SourceControl>().scan.clone();
    let running = scan == Some(Scan::Running);
    let mut list = v_flex().w_full().gap_1();
    match &scan {
        None => list = list.child(div().text_sm().text_color(theme.muted_foreground).child("Rescan to see the hosts of your projects.")),
        Some(Scan::Running) => list = list.child(div().text_sm().text_color(theme.muted_foreground).child("Looking…")),
        Some(Scan::Failed(why)) => list = list.child(div().text_sm().text_color(theme.danger).child(why.clone())),
        Some(Scan::Found(hosts)) if hosts.is_empty() => {
            list = list.child(div().text_sm().text_color(theme.muted_foreground).child("No project has a remote on a known host."))
        }
        Some(Scan::Found(hosts)) => {
            for host in hosts {
                let (state, color) = host_state(host, cx);
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("host-{}-{}", host.kind.label(), host.host)))
                        .w_full()
                        .gap_2()
                        .text_sm()
                        .child(div().font_weight(FontWeight::MEDIUM).child(format!("{} · {}", host.kind.label(), host.host)))
                        .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(host.repos.join(", ")))
                        .child(div().text_color(color).child(state)),
                );
            }
        }
    }
    v_flex()
        .w_full()
        .gap_2()
        .child(list)
        .child(
            h_flex().child(
                Button::new("rescan-hosts")
                    .small()
                    .outline()
                    .label("Rescan")
                    .loading(running)
                    .disabled(running)
                    .on_click(|_, _, cx| rescan(cx)),
            ),
        )
        .into_any_element()
}

/// The sign-in state of a host, in words, and its colour.
fn host_state(host: &DetectedHost, cx: &App) -> (String, Hsla) {
    let theme = cx.theme();
    match &host.auth {
        ForgeAuth::Ready { account } if account.is_empty() => (format!("{} signed in", host.program), theme.success),
        ForgeAuth::Ready { account } => (format!("Signed in as {account}"), theme.success),
        ForgeAuth::NotInstalled { program, .. } => (format!("{program} isn’t installed"), theme.warning),
        ForgeAuth::SignedOut { fix, .. } => (format!("Signed out: run {fix}"), theme.warning),
        ForgeAuth::Unsupported => ("Not supported yet".to_owned(), theme.muted_foreground),
        ForgeAuth::Disabled => ("Turned off".to_owned(), theme.muted_foreground),
        ForgeAuth::NeedsToken => ("Needs a token".to_owned(), theme.warning),
    }
}

// ── Fields ───────────────────────────────────────────────────────────────

fn switch(
    value: impl Fn(&SourceControlSettings) -> bool + 'static,
    set: impl Fn(&mut SourceControlSettings, bool) + 'static,
    default: bool,
) -> SettingField<bool> {
    SettingField::switch(move |cx| value(get(cx)), move |v, cx| update(cx, |s| set(s, v))).default_value(default)
}

fn text_field(
    placeholder: &str,
    masked: bool,
    value: impl Fn(&SourceControlSettings) -> String + 'static,
    set: impl Fn(&mut SourceControlSettings, String) + 'static,
) -> SettingField<SharedString> {
    SettingField::text(
        SharedString::from(placeholder.to_owned()),
        masked,
        move |cx| SharedString::from(value(get(cx))),
        move |v: SharedString, cx| update(cx, |s| set(s, v.to_string())),
    )
    .default_value(SharedString::default())
}

/// A menu over `values`, by index.
fn menu<T: Copy + PartialEq + 'static>(
    values: Vec<(T, SharedString)>,
    value: impl Fn(&SourceControlSettings) -> T + 'static,
    set: impl Fn(&mut SourceControlSettings, T) + 'static,
    default: T,
) -> SettingField<SharedString> {
    let keys: Vec<T> = values.iter().map(|(v, _)| *v).collect();
    let options = values.into_iter().enumerate().map(|(ix, (_, label))| (SharedString::from(ix.to_string()), label)).collect();
    let index = |keys: &[T], v: T| SharedString::from(keys.iter().position(|k| *k == v).unwrap_or(0).to_string());
    let default = index(&keys, default);
    let read = keys.clone();
    SettingField::dropdown(options, move |cx| index(&read, value(get(cx))), move |picked: SharedString, cx| {
        if let Some(&v) = picked.parse::<usize>().ok().and_then(|ix| keys.get(ix)) {
            update(cx, |s| set(s, v));
        }
    })
    .default_value(default)
}

fn interval_field() -> SettingField<SharedString> {
    let values = INTERVALS.iter().map(|(secs, label)| (*secs, SharedString::from(*label))).collect();
    // A value set elsewhere shows as the nearest offered one.
    let nearest = |secs: u32| INTERVALS.iter().min_by_key(|(s, _)| s.abs_diff(secs)).map(|(s, _)| *s).unwrap_or(30);
    menu(values, move |s| nearest(s.fetch_interval_secs), |s, v| s.fetch_interval_secs = v, 30)
}

fn backend_field() -> SettingField<SharedString> {
    let values = TextBackend::ALL.iter().map(|b| (*b, SharedString::from(b.label()))).collect();
    menu(values, |s| s.text.backend, |s, v| s.text.backend = v, TextBackend::Agent)
}

fn style_field() -> SettingField<SharedString> {
    let values = WritingStyle::ALL.iter().map(|w| (*w, SharedString::from(w.label()))).collect();
    menu(values, |s| s.text.style, |s, v| s.text.style = v, WritingStyle::Repository)
}

#[cfg(test)]
mod tests {
    use super::INTERVALS;

    #[test]
    fn the_default_interval_is_offered() {
        assert!(INTERVALS.iter().any(|(s, _)| *s == orbit_proto::SourceControlSettings::default().fetch_interval_secs));
        assert!(INTERVALS.iter().all(|(s, _)| *s >= orbit_proto::MIN_FETCH_SECS));
    }
}
