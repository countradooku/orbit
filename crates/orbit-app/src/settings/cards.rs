//! Settings › Agents' cards: one per agent instance, each a section of the
//! page titled with the agent's name. Its first row is the header: a
//! status dot and word (Ready, Signed out, Not found, Checking, Off), the
//! version and account, "Update to …" when a newer version is out, and a
//! switch that offers it in the model picker or not. Folded rows follow,
//! closed at first: Program, Environment, Secret variables, Custom models
//! and Config folder. A folded row that holds something besides the
//! defaults says what.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_core::provider::presets;
use orbit_proto::*;

use super::agent_editor::{self, edit_instance, join_args, split_args};
use super::kit::{FieldPlace, RenderOptions, SettingGroup, SettingItem};
use super::{get, providers, update};
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::ui;
use crate::ui::NamedTooltip as _;

/// Where a card's instance comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    /// The built-in instance of a runtime (Claude Code, Codex, OpenCode,
    /// Pi): its program and environment are the runtime's settings.
    Builtin,
    /// A known ACP agent or a plugin's agent, maybe changed here.
    Preset,
    /// Added here or from the ACP registry: it can be removed.
    Custom,
}

/// One card: an instance as Orbit runs it (its preset with any change made
/// here), switched on or off.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AgentCard {
    pub instance: ProviderInstance,
    pub origin: Origin,
    /// The section's title: the instance's name, with its id when another
    /// card has the same name.
    pub title: String,
}

/// The cards, in the model picker's order, and the names of the known ACP
/// agents that have none because they aren't installed. A built-in
/// runtime always has a card; a preset has one once `found` (its probe
/// found it) or once it is changed here.
pub(super) fn cards(configured: &[ProviderInstance], found: &dyn Fn(&str) -> bool) -> (Vec<AgentCard>, Vec<String>) {
    let mut out = Vec::new();
    let mut missing = Vec::new();
    for preset in presets::all() {
        let id = preset.instance.id.clone();
        let builtin = preset.instance.kind != ProviderKind::Acp && preset.instance.kind.id() == id;
        let changed = configured.iter().find(|c| c.id == id);
        if builtin || changed.is_some() || preset.always_listed || found(&id) {
            let instance = changed.cloned().unwrap_or(preset.instance);
            let instance = if builtin { ProviderInstance { enabled: instance.enabled, ..ProviderInstance::builtin(instance.kind) } } else { instance };
            out.push(AgentCard { title: String::new(), instance, origin: if builtin { Origin::Builtin } else { Origin::Preset } });
        } else if preset.instance.kind == ProviderKind::Acp && !presets::is_plugin_agent(&id) {
            missing.push(preset.instance.display_name().to_owned());
        }
    }
    for c in configured {
        if !out.iter().any(|card| card.instance.id == c.id) {
            out.push(AgentCard { title: String::new(), instance: c.clone(), origin: Origin::Custom });
        }
    }
    let names: Vec<String> = out.iter().map(|c| c.instance.display_name().to_owned()).collect();
    for card in &mut out {
        let name = card.instance.display_name();
        card.title = if names.iter().filter(|n| *n == name).count() > 1 { format!("{name} ({})", card.instance.id) } else { name.to_owned() };
    }
    (out, missing)
}

/// What a card's dot and word say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    /// Switched off: not offered in the model picker.
    Off,
    Checking,
    NotFound,
    SignedOut,
    /// Found, but its check said something went wrong (the probe's
    /// message, which a healthy check leaves empty).
    Problem,
    Ready,
}

impl Status {
    /// `checking`: whether the engine is still checking agents. OpenCode
    /// and Pi are left out of the provider list while not installed, so
    /// once the checks are done an instance with no entry was not found.
    pub(super) fn of(info: Option<&ProviderInfo>, enabled: bool, checking: bool) -> Self {
        if !enabled {
            return Status::Off;
        }
        let Some(info) = info else { return if checking { Status::Checking } else { Status::NotFound } };
        if info.message.as_deref() == Some("Checking…") {
            Status::Checking
        } else if !info.installed {
            Status::NotFound
        } else if info.signed_in == Some(false) {
            Status::SignedOut
        } else if info.message.is_some() {
            // A healthy check says nothing; an ACP agent that failed its
            // handshake still lists its default model.
            Status::Problem
        } else {
            Status::Ready
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Status::Off => "Off",
            Status::Checking => "Checking",
            Status::NotFound => "Not found",
            Status::SignedOut => "Signed out",
            Status::Problem => "Not working",
            Status::Ready => "Ready",
        }
    }

    fn color(self, theme: &gpui_kit::component::Theme) -> Hsla {
        match self {
            Status::Ready => theme.success,
            Status::SignedOut => theme.warning,
            Status::Problem => theme.danger,
            Status::Off | Status::Checking | Status::NotFound => theme.muted_foreground,
        }
    }
}

/// The line under the status: the account and models when ready, else what
/// the check said.
pub(super) fn status_detail(status: Status, info: Option<&ProviderInfo>) -> Option<String> {
    match status {
        Status::Off => Some("Not offered in the model picker.".into()),
        Status::Checking => None,
        Status::Ready => {
            let info = info?;
            let mut parts: Vec<String> = info.account.iter().cloned().collect();
            let n = info.models.len();
            if n > 0 {
                parts.push(format!("{n} model{}", if n == 1 { "" } else { "s" }));
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        }
        Status::NotFound => {
            Some(info.and_then(|i| i.message.clone()).unwrap_or_else(|| "Not found on PATH or in the usual install locations.".into()))
        }
        Status::SignedOut | Status::Problem => info.and_then(|i| i.message.clone()),
    }
}

// ── Folds ────────────────────────────────────────────────────────────────

/// The folded rows open now, by `instance/title`.
#[derive(Default)]
struct OpenFolds(HashSet<String>);

impl Global for OpenFolds {}

fn fold_open(key: &str, cx: &App) -> bool {
    cx.try_global::<OpenFolds>().is_some_and(|f| f.0.contains(key))
}

fn toggle_fold(key: &str, cx: &mut App) {
    let folds = &mut cx.default_global::<OpenFolds>().0;
    if !folds.remove(key) {
        folds.insert(key.to_owned());
    }
    cx.refresh_windows();
}

/// Debug builds: `ORBIT_DEBUG_AGENTS="open=claude/Program,gemini/Program"`
/// opens folds at the first render, for screenshots.
fn debug_open(cx: &mut App) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if !cfg!(debug_assertions) || DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    let Ok(spec) = std::env::var("ORBIT_DEBUG_AGENTS") else { return };
    for part in spec.split(';') {
        if let Some(list) = part.trim().strip_prefix("open=") {
            let folds = &mut cx.default_global::<OpenFolds>().0;
            folds.extend(list.split(',').map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()));
        }
    }
}

type Summary = Rc<dyn Fn(&App) -> Option<String>>;
type Body = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// A folded row: a disclosure line with the title and, folded, a summary
/// of what differs from the defaults; open, `body` under it.
fn fold(instance: &str, title: &'static str, dim: bool, summary: Summary, body: Body) -> SettingItem {
    let key = format!("{instance}/{title}");
    SettingItem::render(move |_, window, cx| {
        let open = fold_open(&key, cx);
        let theme = cx.theme().clone();
        let id = SharedString::from(format!("fold-{key}"));
        let focus = ui::row_focus(id.clone(), window, cx);
        let summary = if open { None } else { summary(cx) };
        let (click, activate) = (key.clone(), key.clone());
        let header = h_flex()
            .id(id)
            .w_full()
            .min_w_0()
            .gap_2()
            .rounded(theme.radius)
            .when(dim, |el| el.opacity(0.6))
            .child(
                Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                    .size_4()
                    .flex_none()
                    .text_color(theme.muted_foreground),
            )
            .child(div().flex_none().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(title))
            .when_some(summary, |el, summary| {
                el.child(div().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(summary))
            })
            .on_click(move |_, _, cx| toggle_fold(&click, cx));
        let header = ui::focusable_row(header, &focus, move |_, cx| toggle_fold(&activate, cx), &theme);
        v_flex().w_full().gap_3().child(header).when(open, |el| el.child(div().w_full().pl_6().child(body(window, cx))))
    })
    .titled(title)
}

/// A labelled field inside a fold: the label, the control, then help.
fn field(label: &'static str, help: Option<String>, control: AnyElement, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .gap_1p5()
        .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(label))
        .child(control)
        .when_some(help, |el, help| el.child(div().max_w(rems(42.)).text_xs().text_color(theme.muted_foreground).child(help)))
}

/// A control inside a fold whose title names it already, with help under
/// it.
fn bare(help: String, control: AnyElement, cx: &App) -> Div {
    v_flex()
        .w_full()
        .gap_1p5()
        .child(control)
        .child(div().max_w(rems(42.)).text_xs().text_color(cx.theme().muted_foreground).child(help))
}

/// A one-line text field inside a fold, kept by `key`.
fn text(
    key: String,
    title: &'static str,
    placeholder: impl Into<SharedString>,
    value: impl Fn(&App) -> String + 'static,
    set: impl Fn(String, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let place = FieldPlace { key: key.into(), title: title.into(), options: RenderOptions::new(Axis::Vertical, false) };
    super::controls::text_input(&place, placeholder.into(), false, value, set).render(window, cx)
}

struct EnvFieldState {
    input: Entity<TextareaState>,
    _change: Subscription,
}

type EnvRead = Rc<dyn Fn(&App) -> Vec<EnvVar>>;
type EnvWrite = Rc<dyn Fn(Vec<EnvVar>, &mut App)>;

/// `NAME=value` lines, read and written through closures.
fn env_editor(key: String, read: EnvRead, write: EnvWrite, window: &mut Window, cx: &mut App) -> AnyElement {
    let env = read(cx);
    let state = window.use_keyed_state(SharedString::from(format!("agent-env-{key}")), cx, {
        let text = format_env(&env);
        move |window, cx| {
            let input = cx.new(|cx| {
                TextareaState::new(window, cx).auto_grow(2, 10).placeholder("HTTPS_PROXY=http://proxy.example:8080").default_value(text)
            });
            let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    write(parse_env(&input.read(cx).value()), cx);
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
    div().w_full().font_family(cx.theme().mono_font_family.clone()).child(Textarea::new(&input)).into_any_element()
}

fn count(n: usize, one: &str, many: &str) -> Option<String> {
    match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    }
}

// ── A card ───────────────────────────────────────────────────────────────

/// The section of one card.
pub(super) fn group(app: &Entity<AppState>, card: AgentCard, cx: &mut App) -> SettingGroup {
    debug_open(cx);
    let id = card.instance.id.clone();
    let dim = !card.instance.enabled;
    let mut items = vec![header(app, &card)];
    items.push(match card.origin {
        Origin::Builtin => builtin_program(app, card.instance.kind, dim),
        Origin::Preset | Origin::Custom => instance_program(app, &card, dim),
    });
    items.push(match card.origin {
        Origin::Builtin => builtin_environment(card.instance.kind, dim),
        Origin::Preset | Origin::Custom => instance_environment(&id, dim),
    });
    items.push(secrets(app, &id, card.instance.display_name(), dim));
    items.push(models(app, &id, dim));
    if card.instance.kind == ProviderKind::Claude {
        items.push(compaction(app, &card, dim));
    }
    if let Some(var) = card.instance.kind.config_dir_env() {
        items.push(match card.origin {
            Origin::Builtin => builtin_config_dir(card.instance.kind, var, dim),
            Origin::Preset | Origin::Custom => instance_config_dir(&id, var, dim),
        });
    }
    SettingGroup::new().title(card.title).items(items)
}

fn header(app: &Entity<AppState>, card: &AgentCard) -> SettingItem {
    let (app, card) = (app.clone(), card.clone());
    let keywords = ["status", "version", "account", "update", "enable", "disable", "on", "off", "agent", card.instance.kind.label(), &card.instance.id]
        .map(str::to_owned);
    SettingItem::render(move |_, _, cx| {
        let theme = cx.theme().clone();
        let id = card.instance.id.clone();
        let name = card.instance.display_name().to_owned();
        let providers = &app.read(cx).state().providers;
        let info = providers.iter().find(|p| p.instance_id() == id).cloned();
        let checking = providers.is_empty() || providers.iter().any(|p| p.message.as_deref() == Some("Checking…"));
        let status = Status::of(info.as_ref(), card.instance.enabled, checking);
        let detail = status_detail(status, info.as_ref());
        let version = info.as_ref().and_then(|i| i.version.clone());
        let update_now = card.instance.enabled.then(|| providers::update_button(&app, &id, &name, cx)).flatten();
        let sign_in = (card.instance.enabled && card.instance.kind == ProviderKind::Acp && info.as_ref().is_some_and(|i| i.installed))
            .then(|| providers::sign_in_button(&app, &id, &name));
        let restore = (card.origin == Origin::Preset && agent_editor::differs_from_preset(&card.instance)).then(|| {
            let id = id.clone();
            Button::new(SharedString::from(format!("restore-agent-{id}")))
                .ghost()
                .small()
                .icon(Icon::new(Lucide::Undo2))
                .named_tooltip(format!("Put {name}’s program, environment and folder back to Orbit’s defaults"))
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    update(cx, move |s| {
                        edit_instance(s, &id, |i| {
                            if let Some(preset) = agent_editor::preset(&i.id) {
                                *i = ProviderInstance { enabled: i.enabled, ..preset };
                            }
                        })
                    })
                })
        });
        let remove = (card.origin == Origin::Custom).then(|| {
            let (id, name) = (id.clone(), name.clone());
            Button::new(SharedString::from(format!("remove-agent-{id}")))
                .ghost()
                .small()
                .icon(Icon::new(Lucide::Trash))
                .named_tooltip(format!("Remove {name}…"))
                .on_click(move |_, window, cx| agent_editor::confirm_remove(id.clone(), name.clone(), window, cx))
        });
        let switch_id = id.clone();
        h_flex()
            .w_full()
            .gap_4()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().size_2().flex_none().rounded_full().bg(status.color(&theme)))
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(status.label()))
                            .when_some(version, |el, version| {
                                el.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_color(theme.muted_foreground)
                                        .child(version),
                                )
                            }),
                    )
                    .when_some(detail, |el, detail| {
                        el.child(div().pl_4().max_w(rems(42.)).text_xs().text_color(theme.muted_foreground).child(detail))
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .children(update_now)
                    .children(sign_in)
                    .children(restore)
                    .children(remove)
                    .child(
                        Switch::new(SharedString::from(format!("enable-agent-{id}")))
                            .accessibility_label(format!("Offer {name} in the model picker"))
                            .checked(card.instance.enabled)
                            .small()
                            .on_click(move |on: &bool, _, cx| {
                                let (id, on) = (switch_id.clone(), *on);
                                update(cx, move |s| edit_instance(s, &id, |i| i.enabled = on));
                            }),
                    ),
            )
    })
    .keywords(keywords)
}

// Built-in runtimes: their program and environment are the runtime's
// settings, which every instance of the runtime shares.

fn builtin_program(app: &Entity<AppState>, kind: ProviderKind, dim: bool) -> SettingItem {
    let app = app.clone();
    let summary: Summary = Rc::new(move |cx| Some(get(cx).provider(kind).binary).filter(|b| !b.is_empty()));
    let body: Body = Rc::new(move |window, cx| {
        let info = app.read(cx).state().providers.iter().find(|p| p.kind == kind && p.instance_id() == kind.id()).cloned();
        let program = kind.id().to_owned();
        let found = match info.as_ref().filter(|i| i.installed).and_then(|i| i.binary.clone()) {
            Some(path) => format!("Leave empty to find {program} on PATH and in the usual install locations. Found {path}."),
            None => format!("Leave empty to find {program} on PATH and in the usual install locations."),
        };
        let input = text(
            format!("agent-binary-{program}"),
            "Path",
            program.clone(),
            move |cx| get(cx).provider(kind).binary,
            move |v, cx| update(cx, |s| s.provider_mut(kind).binary = v),
            window,
            cx,
        );
        field("Path", Some(found), input, cx).into_any_element()
    });
    fold(kind.id(), "Program", dim, summary, body).keywords(["binary", "path", "executable", "cli"])
}

/// The runtime's environment without its config folder variable, which the
/// Config folder row edits.
fn runtime_env(kind: ProviderKind, cx: &App) -> Vec<EnvVar> {
    let var = kind.config_dir_env();
    // The compaction window has its own field.
    super::compaction::without(get(cx).provider(kind).env.into_iter().filter(|v| Some(v.name.as_str()) != var).collect())
}

fn builtin_environment(kind: ProviderKind, dim: bool) -> SettingItem {
    let summary: Summary = Rc::new(move |cx| count(runtime_env(kind, cx).len(), "variable", "variables"));
    let body: Body = Rc::new(move |window, cx| {
        let read: EnvRead = Rc::new(move |cx| runtime_env(kind, cx));
        let write: EnvWrite = Rc::new(move |env, cx| {
            update(cx, |s| {
                let var = kind.config_dir_env();
                let runtime = s.provider_mut(kind);
                // The folder stays unless the lines name it themselves.
                let folder: Vec<EnvVar> = runtime.env.iter().filter(|v| Some(v.name.as_str()) == var).cloned().collect();
                let names_folder = env.iter().any(|v| Some(v.name.as_str()) == var);
                let env = super::compaction::keep(&runtime.env, env);
                runtime.env = env;
                if !names_folder {
                    runtime.env.extend(folder);
                }
            })
        });
        let editor = env_editor(kind.id().to_owned(), read, write, window, cx);
        bare(
            "One NAME=value per line, such as a proxy or an API base URL. Stored in plain text: keep keys in Secret variables, or use a 1Password reference (op://vault/item/field)."
                .into(),
            editor,
            cx,
        )
        .into_any_element()
    });
    fold(kind.id(), "Environment", dim, summary, body).keywords(["env", "variables", "proxy"])
}

fn builtin_config_dir(kind: ProviderKind, var: &'static str, dim: bool) -> SettingItem {
    let read = move |cx: &App| get(cx).provider(kind).env.into_iter().find(|v| v.name == var).map(|v| v.value).unwrap_or_default();
    let summary: Summary = Rc::new(move |cx| Some(read(cx)).filter(|v| !v.is_empty()));
    let body: Body = Rc::new(move |window, cx| {
        let input = text(
            format!("agent-config-{}", kind.id()),
            "Folder",
            "Default",
            read,
            move |v, cx| {
                update(cx, |s| {
                    let env = &mut s.provider_mut(kind).env;
                    env.retain(|e| e.name != var);
                    if !v.trim().is_empty() {
                        env.push(EnvVar::new(var, v.trim()));
                    }
                })
            },
            window,
            cx,
        );
        let help = format!("Another folder for its settings and sign-in, given to it as {var}. Empty uses its own default.");
        field("Folder", Some(help), input, cx).into_any_element()
    });
    fold(kind.id(), "Config folder", dim, summary, body).keywords(["config", "folder", "account", var])
}

// Instances: presets and agents added here.

fn instance_program(app: &Entity<AppState>, card: &AgentCard, dim: bool) -> SettingItem {
    let (app, id, origin) = (app.clone(), card.instance.id.clone(), card.origin);
    let read_id = id.clone();
    let summary: Summary = Rc::new(move |cx| {
        let instance = agent_editor::effective(&get(cx).agents.instances, &read_id)?;
        let changed = origin == Origin::Custom || agent_editor::differs_from_preset(&instance);
        changed.then(|| [instance.binary.clone(), join_args(&instance.args)].join(" ").trim().to_owned()).filter(|s| !s.is_empty())
    });
    let body: Body = Rc::new(move |window, cx| {
        let theme = cx.theme().clone();
        let current = agent_editor::effective(&get(cx).agents.instances, &id).unwrap_or_default();
        let preset = agent_editor::preset(&id);
        let edit = |id: &str, f: fn(&mut ProviderInstance, String)| {
            let id = id.to_owned();
            move |v: String, cx: &mut App| {
                let id = id.clone();
                update(cx, move |s| edit_instance(s, &id, |i| f(i, v)))
            }
        };
        let read = |id: &str, f: fn(&ProviderInstance) -> String| {
            let id = id.to_owned();
            move |cx: &App| agent_editor::effective(&get(cx).agents.instances, &id).map(|i| f(&i)).unwrap_or_default()
        };
        let name = text(
            format!("agent-name-{id}"),
            "Name",
            preset.as_ref().map(|p| p.display_name().to_owned()).unwrap_or_else(|| current.kind.label().to_owned()),
            read(&id, |i| i.name.clone()),
            edit(&id, |i, v| i.name = v.trim().to_owned()),
            window,
            cx,
        );
        let found = app.read(cx).state().providers.iter().find(|p| p.instance_id() == id && p.installed).and_then(|p| p.binary.clone());
        let binary = text(
            format!("agent-binary-{id}"),
            "Program",
            if current.kind == ProviderKind::Acp { "agent".to_owned() } else { current.kind.id().to_owned() },
            read(&id, |i| i.binary.clone()),
            edit(&id, |i, v| i.binary = v.trim().to_owned()),
            window,
            cx,
        );
        let args = text(
            format!("agent-args-{id}"),
            "Arguments",
            "",
            read(&id, |i| join_args(&i.args)),
            edit(&id, |i, v| i.args = split_args(&v)),
            window,
            cx,
        );
        let origin_note = providers::state(&app, cx).and_then(|s| s.extras(&id).and_then(|e| e.registry.clone())).map(|r| {
            format!("Added from the ACP registry: {} {}, run with {}.", r.agent, r.version, r.runner.label())
        });
        let program_help = match found {
            Some(path) => format!("A path, or a name Orbit finds on PATH. Found {path}."),
            None => "A path, or a name Orbit finds on PATH.".to_owned(),
        };
        v_flex()
            .w_full()
            .gap_3()
            .child(field("Name", Some("Shown in the model picker.".into()), name, cx))
            .child(field("Program", Some(program_help), binary, cx))
            .child(field(
                "Arguments",
                Some("Separated by spaces; quote one that holds spaces.".into()),
                args,
                cx,
            ))
            // Where a registry agent came from; an internal id is no help.
            .when_some(origin_note, |el, note| el.child(div().text_xs().text_color(theme.muted_foreground).child(note)))
            .into_any_element()
    });
    fold(&card.instance.id, "Program", dim, summary, body).keywords(["binary", "path", "arguments", "args", "name", "command"])
}

fn instance_environment(id: &str, dim: bool) -> SettingItem {
    let id = id.to_owned();
    let read: EnvRead = {
        let id = id.clone();
        Rc::new(move |cx| {
            super::compaction::without(agent_editor::effective(&get(cx).agents.instances, &id).map(|i| i.env).unwrap_or_default())
        })
    };
    let summary: Summary = {
        let read = read.clone();
        Rc::new(move |cx| count(read(cx).len(), "variable", "variables"))
    };
    let (key, fold_key) = (id.clone(), id.clone());
    let body: Body = Rc::new(move |window, cx| {
        let id = id.clone();
        let write: EnvWrite = Rc::new(move |env, cx| {
            let id = id.clone();
            update(cx, move |s| edit_instance(s, &id, |i| i.env = super::compaction::keep(&i.env, env)))
        });
        let editor = env_editor(key.clone(), read.clone(), write, window, cx);
        bare(
            "One NAME=value per line, added after the runtime’s own. Stored in plain text: keep keys in Secret variables, or use a 1Password reference (op://vault/item/field)."
                .into(),
            editor,
            cx,
        )
        .into_any_element()
    });
    fold(&fold_key, "Environment", dim, summary, body).keywords(["env", "variables", "proxy"])
}

fn instance_config_dir(id: &str, var: &'static str, dim: bool) -> SettingItem {
    let id = id.to_owned();
    let read = {
        let id = id.clone();
        move |cx: &App| agent_editor::effective(&get(cx).agents.instances, &id).map(|i| i.config_dir).unwrap_or_default()
    };
    let summary: Summary = {
        let read = read.clone();
        Rc::new(move |cx| Some(read(cx)).filter(|v| !v.is_empty()))
    };
    let key = id.clone();
    let body: Body = Rc::new(move |window, cx| {
        let id = id.clone();
        let input = text(
            format!("agent-config-{id}"),
            "Folder",
            "Default",
            read.clone(),
            move |v, cx| {
                let id = id.clone();
                update(cx, move |s| edit_instance(s, &id, |i| i.config_dir = v.trim().to_owned()))
            },
            window,
            cx,
        );
        let help = format!("Another folder for its settings and sign-in (another account), given to it as {var}.");
        field("Folder", Some(help), input, cx).into_any_element()
    });
    fold(&key, "Config folder", dim, summary, body).keywords(["config", "folder", "account", var])
}

fn secrets(app: &Entity<AppState>, id: &str, name: &str, dim: bool) -> SettingItem {
    let (app, id, name) = (app.clone(), SharedString::from(id.to_owned()), SharedString::from(name.to_owned()));
    let summary: Summary = {
        let (app, id) = (app.clone(), id.clone());
        Rc::new(move |cx| {
            let names = providers::secret_names(&app, &id, cx);
            if names.len() <= 2 { Some(names.join(", ")).filter(|s| !s.is_empty()) } else { count(names.len(), "secret", "secrets") }
        })
    };
    let key = id.to_string();
    let body: Body = Rc::new(move |_, cx| {
        let kept = match providers::state(&app, cx).map(|s| s.secret_storage) {
            Some(SecretStorage::File) => "in a file only you can read (this computer has no usable keychain)",
            _ => "in the system keychain",
        };
        let editor = providers::secrets_editor(&app, id.clone(), name.clone(), cx);
        bare(format!("API keys and tokens given to the agent as environment variables, kept {kept}."), editor, cx)
            .into_any_element()
    });
    fold(&key, "Secret variables", dim, summary, body).keywords(["secret", "api key", "token", "keychain", "env"])
}

/// Claude Code's auto-compact window: how many tokens of context before it
/// compacts by itself (`super::compaction`).
fn compaction(app: &Entity<AppState>, card: &AgentCard, dim: bool) -> SettingItem {
    let builtin = card.origin == Origin::Builtin;
    let id = card.instance.id.clone();
    let env = {
        let id = id.clone();
        move |cx: &App| {
            if builtin {
                super::compaction::builtin(get(cx))
            } else {
                agent_editor::effective(&get(cx).agents.instances, &id).map(|i| i.env).unwrap_or_default()
            }
        }
    };
    let read = {
        let env = env.clone();
        move |cx: &App| super::compaction::shown(&env(cx))
    };
    let summary: Summary = {
        let (read, app) = (read.clone(), app.clone());
        Rc::new(move |cx| {
            let mut parts: Vec<String> = Some(read(cx)).filter(|v| !v.is_empty()).map(|v| format!("after {v} tokens")).into_iter().collect();
            let idle = super::agent_prefs::idle_compaction(&app, cx);
            if idle != IdleCompaction::default() {
                parts.push(format!("when idle: {}", idle.label().to_lowercase()));
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        })
    };
    let key = id.clone();
    let (app, key_for_menu) = (app.clone(), id.clone());
    let body: Body = Rc::new(move |window, cx| {
        let id = id.clone();
        let input = text(
            format!("agent-compact-{id}"),
            "Auto-compact after",
            "Claude Code’s default",
            read.clone(),
            move |v, cx| {
                // Only a valid size is saved; the help says what is.
                let Ok(tokens) = super::compaction::parse_window(&v) else { return };
                let id = id.clone();
                update(cx, move |s| {
                    if builtin {
                        let runtime = s.provider_mut(ProviderKind::Claude);
                        runtime.env = super::compaction::with_window(std::mem::take(&mut runtime.env), tokens);
                    } else {
                        edit_instance(s, &id, |i| i.env = super::compaction::with_window(std::mem::take(&mut i.env), tokens));
                    }
                })
            },
            window,
            cx,
        );
        let help = "Tokens of context before Claude Code compacts by itself, from 100k to 1m (300000, 300k). Empty keeps its default. Applies to new sessions."
            .to_owned();
        let idle = super::agent_prefs::idle_compaction_menu(&app, &key_for_menu, cx);
        v_flex()
            .w_full()
            .gap_3()
            .child(field("Auto-compact after", Some(help), input, cx))
            .child(field(
                "When idle",
                Some("For a thread over 200,000 tokens: offer to compact it when you return, or compact it while its prompt cache is still warm. Shared by every Claude Code agent on this host.".into()),
                div().child(idle).into_any_element(),
                cx,
            ))
            .into_any_element()
    });
    fold(&key, "Compaction", dim, summary, body)
        .keywords(["compact", "compaction", "context", "window", "tokens", "auto-compact", "idle", "idle compaction", "cache"])
}

fn models(app: &Entity<AppState>, id: &str, dim: bool) -> SettingItem {
    let (app, id) = (app.clone(), SharedString::from(id.to_owned()));
    let summary: Summary = {
        let (app, id) = (app.clone(), id.clone());
        Rc::new(move |cx| count(providers::custom_models(&app, &id, cx).len(), "model", "models"))
    };
    let key = id.to_string();
    let body: Body = Rc::new(move |window, cx| {
        let options = RenderOptions::new(Axis::Vertical, false);
        let editor = providers::custom_models_editor(&app, id.clone(), &options, window, cx);
        bare(
            "One model per line, for models the agent accepts but doesn’t list: ID | name | options (effort=low/medium*/high, fast, thinking, context=200k)."
                .into(),
            editor,
            cx,
        )
        .into_any_element()
    });
    fold(&key, "Custom models", dim, summary, body).keywords(["model", "custom", "picker"])
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would bring in `gpui_kit::test` in place of `#[test]`.
    use super::{Origin, Status, agent_editor, cards, status_detail};
    use orbit_proto::{ModelInfo, ProviderInfo, ProviderInstance, ProviderKind};

    fn info(installed: bool, signed_in: Option<bool>, message: Option<&str>, models: usize) -> ProviderInfo {
        ProviderInfo {
            installed,
            signed_in,
            message: message.map(str::to_owned),
            models: (0..models).map(|i| ModelInfo {
                    slug: format!("m{i}"),
                    name: String::new(),
                    description: None,
                    context_window: 0,
                    is_default: false,
                    options: Vec::new(),
                }).collect(),
            account: Some("ada@example.com".into()),
            ..Default::default()
        }
    }

    #[test]
    fn the_status_word_follows_the_check() {
        assert_eq!(Status::of(Some(&info(true, Some(true), None, 2)), false, false), Status::Off);
        assert_eq!(Status::of(None, true, true), Status::Checking);
        assert_eq!(Status::of(None, true, false), Status::NotFound, "unlisted while not installed, once checked");
        assert_eq!(Status::of(Some(&info(false, None, Some("Checking…"), 0)), true, false), Status::Checking);
        assert_eq!(Status::of(Some(&info(false, None, Some("Install it"), 0)), true, false), Status::NotFound);
        assert_eq!(Status::of(Some(&info(true, Some(false), Some("Sign in"), 2)), true, false), Status::SignedOut);
        assert_eq!(Status::of(Some(&info(true, None, Some("Didn’t answer"), 0)), true, false), Status::Problem);
        assert_eq!(Status::of(Some(&info(true, None, Some("The agent rejected the handshake"), 1)), true, false), Status::Problem);
        let ready = info(true, Some(true), None, 2);
        assert_eq!(Status::of(Some(&ready), true, false), Status::Ready);
        assert_eq!(status_detail(Status::Ready, Some(&ready)).as_deref(), Some("ada@example.com · 2 models"));
        assert_eq!(status_detail(Status::NotFound, None).as_deref(), Some("Not found on PATH or in the usual install locations."));
    }

    #[test]
    fn every_runtime_has_a_card_and_presets_once_found_or_changed() {
        let qwen = ProviderInstance { enabled: false, ..agent_editor::preset("qwen").unwrap() };
        let mine = ProviderInstance { id: "mine".into(), name: "Gemini CLI".into(), kind: ProviderKind::Acp, enabled: true, ..Default::default() };
        let codex_off = ProviderInstance { id: "codex".into(), kind: ProviderKind::Codex, ..Default::default() };
        let (cards, missing) = cards(&[qwen, mine, codex_off], &|id| id == "gemini");
        let ids: Vec<&str> = cards.iter().map(|c| c.instance.id.as_str()).collect();
        assert_eq!(ids, ["claude", "codex", "opencode", "pi", "gemini", "qwen", "mine"]);
        assert!(!cards[1].instance.enabled, "a switched-off runtime keeps its card");
        assert_eq!(cards[1].origin, Origin::Builtin);
        assert_eq!(cards[5].origin, Origin::Preset);
        assert_eq!(cards[6].origin, Origin::Custom);
        assert_eq!(cards[4].title, "Gemini CLI (gemini)", "two cards with one name tell themselves apart");
        assert_eq!(cards[6].title, "Gemini CLI (mine)");
        assert!(missing.contains(&"Grok".to_owned()) && !missing.contains(&"Qwen Code".to_owned()));
    }
}
