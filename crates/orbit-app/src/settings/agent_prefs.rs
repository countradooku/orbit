//! The host's agent preferences in Settings (see `orbit_proto::agent_prefs`):
//!
//! * General › New threads: the default model for new threads on this
//!   host, and the fallback model when the default's agent is out of usage
//!   or switched off.
//! * General › Background activity: pausing when the host is locked, on
//!   battery or in low-power mode, and how often that is read.
//! * Agents: which models the picker shows and in what order, the MCP
//!   servers every session gets, and skills hidden from every agent.
//! * Projects: the agents a project may start turns on, its own fallback
//!   model, its MCP server switches and servers, and its skill switches.
//! * Hosts: the icon this host is drawn with.
//!
//! The record is the engine's. An edit shows at once (a draft kept here)
//! and is sent a moment after the last change; the draft goes once the
//! engine's copy matches it.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::kit::{NumberFieldOptions, RenderOptions, SettingField, SettingGroup, SettingItem};
use crate::app_state::AppState;
use crate::assets::Lucide;

const SAVE_DELAY: Duration = Duration::from_millis(400);

#[derive(Default)]
struct Model {
    /// Edited and not echoed by the engine yet.
    draft: Option<AgentPrefs>,
    save: Option<Task<()>>,
}

impl Global for Model {}

/// The preferences as edited here, else as the engine has them.
pub(crate) fn current(app: &Entity<AppState>, cx: &App) -> AgentPrefs {
    let engine = &app.read(cx).state().agent_prefs.prefs;
    match cx.try_global::<Model>().and_then(|m| m.draft.as_ref()) {
        Some(draft) if draft != engine => draft.clone(),
        _ => engine.clone(),
    }
}

/// Changes the preferences: shown at once, sent shortly after.
pub(crate) fn edit(app: &Entity<AppState>, cx: &mut App, change: impl FnOnce(&mut AgentPrefs)) {
    let mut next = current(app, cx);
    change(&mut next);
    let model = cx.default_global::<Model>();
    model.draft = Some(next.clone());
    let app = app.clone();
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DELAY).await;
        cx.update(|cx| app.read(cx).send(Command::AgentPrefs(AgentPrefsCommand::Set(Box::new(next)))));
    });
    cx.global_mut::<Model>().save = Some(task);
    cx.refresh_windows();
}

/// Why background activity is paused now, if it is.
pub(crate) fn paused(app: &Entity<AppState>, cx: &App) -> Option<PauseReason> {
    app.read(cx).state().agent_prefs.paused
}

// ── Model menus ──────────────────────────────────────────────────────────

/// An installed agent and its models: (config without a model, its name,
/// `(slug, label)` of each model).
type AgentModels = (ThreadConfig, String, Vec<(String, String)>);

/// What picking in a model menu does (`None`: its first entry).
type PickModel = Rc<dyn Fn(Option<ThreadConfig>, &mut App)>;

fn installed_agents(providers: &[ProviderInfo]) -> Vec<AgentModels> {
    providers
        .iter()
        .filter(|p| p.installed && !p.models.is_empty())
        .map(|p| {
            let instance = if p.instance_id() == p.kind.id() { String::new() } else { p.instance.clone() };
            let base = ThreadConfig { provider: p.kind, instance, ..Default::default() };
            let models = p
                .models
                .iter()
                .map(|m| (m.slug.clone(), crate::ui::model_label(&ThreadConfig { model: m.slug.clone(), ..base.clone() }, providers)))
                .collect();
            (base, p.display_name().to_owned(), models)
        })
        .collect()
}

fn config_label(config: &ThreadConfig, providers: &[ProviderInfo]) -> String {
    let agent = providers.iter().find(|p| p.serves(config)).map_or_else(|| config.provider.label().to_owned(), |p| p.display_name().to_owned());
    format!("{agent} · {}", crate::ui::model_label(config, providers))
}

/// A button whose menu picks an agent and model, or `none_label`.
fn model_menu(
    id: impl Into<ElementId>,
    app: &Entity<AppState>,
    chosen: Option<ThreadConfig>,
    none_label: &'static str,
    disabled: bool,
    cx: &App,
    pick: PickModel,
) -> AnyElement {
    let providers = app.read(cx).state().providers.clone();
    let label = chosen.as_ref().map_or_else(|| none_label.to_owned(), |c| config_label(c, &providers));
    let agents = installed_agents(&providers);
    Button::new(id)
        .outline()
        .small()
        .label(label)
        .dropdown_caret(true)
        .disabled(disabled)
        .dropdown_menu(move |menu, window, cx| {
            let none = pick.clone();
            let mut menu = menu.item(PopupMenuItem::new(none_label).checked(chosen.is_none()).on_click(move |_, _, cx| none(None, cx)));
            menu = menu.separator();
            for (base, name, models) in &agents {
                let (base, models, chosen, pick) = (base.clone(), models.clone(), chosen.clone(), pick.clone());
                menu = menu.submenu(name.clone(), window, cx, move |mut sub, _, _| {
                    for (slug, label) in &models {
                        let picked = ThreadConfig { model: slug.clone(), ..base.clone() };
                        let checked = chosen.as_ref().is_some_and(|c| c.same_instance(&picked) && c.model == *slug);
                        let (pick, chosen) = (pick.clone(), chosen.clone());
                        sub = sub.item(PopupMenuItem::new(label.clone()).checked(checked).on_click(move |_, _, cx| {
                            // The same model keeps its options (effort).
                            let config = match chosen.clone() {
                                Some(c) if c.same_instance(&picked) && c.model == picked.model => c,
                                _ => picked.clone(),
                            };
                            pick(Some(config), cx);
                        }));
                    }
                    sub
                });
            }
            menu
        })
        .into_any_element()
}

// ── General › New threads ────────────────────────────────────────────────

/// Default model and Fallback model, for General › New threads.
pub(super) fn new_thread_items(app: &Entity<AppState>) -> Vec<SettingItem> {
    let (default_app, fallback_app) = (app.clone(), app.clone());
    let (reset_default, reset_fallback) = (app.clone(), app.clone());
    let (dirty_default, dirty_fallback) = (app.clone(), app.clone());
    vec![
        SettingItem::new(
            "Default model",
            SettingField::<SharedString>::render(move |options: &RenderOptions, _, cx| {
                let app = default_app.clone();
                let chosen = current(&app, cx).default_model;
                let pick: PickModel =
                    Rc::new(move |config, cx| edit(&app, cx, |p| p.default_model = config.map(|c| ThreadConfig { access: Access::default(), ..c })));
                model_menu("default-model", &default_app, chosen, "Last used", options.is_disabled(), cx, pick)
            })
            .on_reset(
                move |cx| current(&dirty_default, cx).default_model.is_some(),
                move |_, cx| edit(&reset_default, cx, |p| p.default_model = None),
            ),
        )
        .description("What a new thread starts with on this host, unless its project has its own agent and model. Last used starts with the agent and model of the last thread you started.")
        .keywords(["model", "agent", "provider", "default", "new thread"]),
        SettingItem::new(
            "Fallback model",
            SettingField::<SharedString>::render(move |options: &RenderOptions, _, cx| {
                let app = fallback_app.clone();
                let chosen = current(&app, cx).fallback_model;
                let pick: PickModel =
                    Rc::new(move |config, cx| edit(&app, cx, |p| p.fallback_model = config.map(|c| ThreadConfig { access: Access::default(), ..c })));
                model_menu("fallback-model", &fallback_app, chosen, "None", options.is_disabled(), cx, pick)
            })
            .on_reset(
                move |cx| current(&dirty_fallback, cx).fallback_model.is_some(),
                move |_, cx| edit(&reset_fallback, cx, |p| p.fallback_model = None),
            ),
        )
        .description("A new thread starts on this instead when the default’s agent is out of usage, switched off, or switched off for the project. A project can choose its own.")
        .keywords(["model", "fallback", "usage", "limit", "quota", "unavailable"]),
    ]
}

// ── General › Background activity ────────────────────────────────────────

/// The power pauses, for General › Sessions (advanced).
pub(super) fn power_items(app: &Entity<AppState>) -> Vec<SettingItem> {
    let switch = |title: &'static str, description: &'static str, keywords: &'static [&'static str], get: fn(&PowerPrefs) -> bool, set: fn(&mut PowerPrefs, bool)| {
        let (get_app, set_app) = (app.clone(), app.clone());
        SettingItem::new(
            title,
            SettingField::switch(move |cx| get(&current(&get_app, cx).power), move |v, cx| edit(&set_app, cx, |p| set(&mut p.power, v))),
        )
        .description(description)
        .keywords(keywords.iter().copied())
        .advanced()
    };
    let interval = |title: &'static str, description: &'static str, get: fn(&PowerPrefs) -> u32, set: fn(&mut PowerPrefs, u32), default: f64| {
        let (get_app, set_app) = (app.clone(), app.clone());
        SettingItem::new(
            title,
            SettingField::number_input(
                NumberFieldOptions { min: f64::from(POWER_INTERVAL_MIN), max: f64::from(POWER_INTERVAL_MAX), step: 5. },
                move |cx| f64::from(get(&current(&get_app, cx).power)),
                move |v, cx| edit(&set_app, cx, |p| set(&mut p.power, v.round().clamp(f64::from(POWER_INTERVAL_MIN), f64::from(POWER_INTERVAL_MAX)) as u32)),
            )
            .default_value(default),
        )
        .description(description)
        .keywords(["power", "interval", "monitor", "seconds"])
        .advanced()
    };
    let status_app = app.clone();
    let defaults = PowerPrefs::default();
    vec![
        SettingItem::new(
            "Background activity now",
            SettingField::<SharedString>::render(move |_, _, cx| {
                let (text, color) = match paused(&status_app, cx) {
                    Some(reason) => (reason.label().to_owned(), cx.theme().warning),
                    None => ("Running".to_owned(), cx.theme().muted_foreground),
                };
                div().text_sm().text_color(color).child(text)
            }),
        )
        .description("Pull request checks, automatic fetches, agent update checks and usage reads. Agents’ turns never pause.")
        .keywords(["pause", "battery", "power", "paused"])
        .advanced(),
        switch("Pause when the computer is locked", "Background activity waits while the screen is locked.", &["lock", "screen", "pause"], |p| p.pause_when_locked, |p, v| p.pause_when_locked = v),
        switch("Pause on battery", "Background activity waits while the computer runs on battery.", &["battery", "power", "pause"], |p| p.pause_on_battery, |p, v| p.pause_on_battery = v),
        switch(
            "Pause in low-power mode",
            "Background activity waits while the computer is in Low Power Mode or a power-saver profile.",
            &["low power", "battery saver", "energy", "pause"],
            |p| p.pause_when_low_power,
            |p, v| p.pause_when_low_power = v,
        ),
        switch(
            "Pause when a client is in low-power mode",
            "Background activity on this host waits while a computer or phone connected to it says it is in low-power mode.",
            &["client", "phone", "low power", "pause"],
            |p| p.pause_when_client_low_power,
            |p, v| p.pause_when_client_low_power = v,
        ),
        interval("Check power while agents work", "Seconds between readings of the power state while a turn runs.", |p| p.active_interval_s, |p, v| p.active_interval_s = v, f64::from(defaults.active_interval_s)),
        interval("Check power while idle", "Seconds between readings while no agent works. Nothing is read while no pause is switched on.", |p| p.idle_interval_s, |p, v| p.idle_interval_s = v, f64::from(defaults.idle_interval_s)),
    ]
}

// ── Agents › Models in the picker ────────────────────────────────────────

/// The models of `info` as the picker lists them: the chosen order first,
/// then the agent's.
pub(crate) fn arranged_models(info: &ProviderInfo, prefs: &AgentPrefs) -> Vec<ModelInfo> {
    let mut models = info.models.clone();
    if let Some(own) = prefs.model_prefs(info.instance_id()) {
        own.arrange(&mut models, |m| m.slug.as_str());
    }
    models
}

/// Whether the picker hides `slug` of `instance`.
pub(crate) fn model_hidden(prefs: &AgentPrefs, instance: &str, slug: &str) -> bool {
    prefs.model_prefs(instance).is_some_and(|m| m.is_hidden(slug))
}

fn models_list(app: &Entity<AppState>, info: &ProviderInfo, cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let prefs = current(app, cx);
    let instance = info.instance_id().to_owned();
    let models = arranged_models(info, &prefs);
    let listed: Vec<String> = models.iter().map(|m| m.slug.clone()).collect();
    let count = models.len();
    v_flex()
        .w_full()
        .gap_0p5()
        .children(models.into_iter().enumerate().map(|(ix, model)| {
            let key = format!("{instance}-{}", model.slug);
            let hidden = model_hidden(&prefs, &instance, &model.slug);
            let can_hide = !model.slug.is_empty();
            let nudge = |delta: i32| {
                let (app, instance, listed, slug) = (app.clone(), instance.clone(), listed.clone(), model.slug.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| edit(&app, cx, |p| p.model_prefs_mut(&instance).nudge(&listed, &slug, delta))
            };
            let toggle = {
                let (app, instance, slug) = (app.clone(), instance.clone(), model.slug.clone());
                move |on: &bool, _: &mut Window, cx: &mut App| {
                    let (on, instance, slug) = (*on, instance.clone(), slug.clone());
                    edit(&app, cx, move |p| {
                        let own = p.model_prefs_mut(&instance);
                        own.hidden.retain(|h| *h != slug);
                        if !on {
                            own.hidden.push(slug);
                        }
                    })
                }
            };
            h_flex()
                .id(SharedString::from(format!("picker-model-{key}")))
                .gap_2()
                .px_1()
                .py_0p5()
                .rounded(theme.radius)
                .hover(|s| s.bg(theme.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .truncate()
                        .when(hidden, |d| d.text_color(theme.muted_foreground))
                        .child(if model.name.is_empty() { model.slug.clone() } else { model.name.clone() }),
                )
                .child(
                    Button::new(SharedString::from(format!("picker-up-{key}")))
                        .ghost()
                        .xsmall()
                        .icon(Lucide::ArrowUp)
                        .tooltip("Move up")
                        .when(ix == 0, |b| b.invisible())
                        .on_click(nudge(-1)),
                )
                .child(
                    Button::new(SharedString::from(format!("picker-down-{key}")))
                        .ghost()
                        .xsmall()
                        .icon(Lucide::ArrowDown)
                        .tooltip("Move down")
                        .when(ix + 1 == count, |b| b.invisible())
                        .on_click(nudge(1)),
                )
                .child(
                    Switch::new(SharedString::from(format!("picker-shown-{key}")))
                        .checked(!hidden)
                        .small()
                        .disabled(!can_hide)
                        .tooltip(if can_hide { "Shown in the model picker" } else { "The agent’s default model is always shown" })
                        .on_click(toggle),
                )
        }))
        .into_any_element()
}

/// One item per installed agent: its models, each with a switch and a
/// place in the list.
pub(super) fn models_group(app: &Entity<AppState>, cx: &App) -> SettingGroup {
    let providers: Vec<ProviderInfo> = app.read(cx).state().providers.iter().filter(|p| p.installed && !p.models.is_empty()).cloned().collect();
    let mut group = SettingGroup::new()
        .title("Models in the picker")
        .description("Hide models you never use and put the ones you use first. A thread already on a hidden model keeps it.");
    for info in providers {
        let (app, instance, reset_app, dirty_app) = (app.clone(), info.instance_id().to_owned(), app.clone(), app.clone());
        let (reset_id, dirty_id) = (instance.clone(), instance.clone());
        group = group.item(
            SettingItem::new(
                info.display_name().to_owned(),
                SettingField::<SharedString>::render(move |_, _, cx| {
                    let info = app.read(cx).state().providers.iter().find(|p| p.instance_id() == instance).cloned();
                    match info {
                        Some(info) => models_list(&app, &info, cx),
                        None => div().into_any_element(),
                    }
                })
                .on_reset(
                    move |cx| current(&dirty_app, cx).model_prefs(&dirty_id).is_some(),
                    move |_, cx| {
                        let id = reset_id.clone();
                        edit(&reset_app, cx, move |p| p.models.retain(|m| m.instance != id))
                    },
                ),
            )
            .layout(Axis::Vertical)
            .keywords(["hide", "order", "reorder", "models", "picker"]),
        );
    }
    group
}

// ── MCP servers ──────────────────────────────────────────────────────────

/// Where a server is kept: the host's list, or a project's.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Host,
    Project(ProjectId),
}

fn servers_in(prefs: &AgentPrefs, scope: Scope) -> Vec<McpServerConfig> {
    match scope {
        Scope::Host => prefs.mcp_servers.clone(),
        Scope::Project(p) => prefs
            .project(p)
            .map(|own| {
                own.mcp_servers
                    .iter()
                    .filter_map(|o| o.transport.clone().map(|t| McpServerConfig { name: o.name.clone(), enabled: o.enabled, transport: t }))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn put_server(prefs: &mut AgentPrefs, scope: Scope, old: Option<&str>, server: McpServerConfig) {
    match scope {
        Scope::Host => {
            let list = &mut prefs.mcp_servers;
            match old.and_then(|o| list.iter().position(|s| s.name == o)) {
                Some(ix) => list[ix] = server,
                None => list.push(server),
            }
        }
        Scope::Project(p) => {
            let list = &mut prefs.project_mut(p).mcp_servers;
            let entry = McpServerOverride { name: server.name, enabled: server.enabled, transport: Some(server.transport) };
            match old.and_then(|o| list.iter().position(|s| s.name == o)) {
                Some(ix) => list[ix] = entry,
                None => list.push(entry),
            }
        }
    }
}

fn remove_server(prefs: &mut AgentPrefs, scope: Scope, name: &str) {
    match scope {
        Scope::Host => prefs.mcp_servers.retain(|s| s.name != name),
        Scope::Project(p) => prefs.project_mut(p).mcp_servers.retain(|s| s.name != name),
    }
}

/// `NAME=value` lines, as the dialog shows variables.
pub(crate) fn format_vars(vars: &[McpVar]) -> String {
    vars.iter().filter(|v| !v.secret).map(|v| format!("{}={}", v.name, v.value)).collect::<Vec<_>>().join("\n")
}

/// Variables from `NAME=value` lines (a header may be `Name: value`).
pub(crate) fn parse_vars(text: &str, secret: bool) -> Vec<McpVar> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (name, value) = line.split_once('=').or_else(|| line.split_once(':'))?;
            let name = name.trim();
            (!name.is_empty()).then(|| McpVar { name: name.to_owned(), value: value.trim().to_owned(), secret, stored: false })
        })
        .collect()
}

/// The secret variables to save: those typed (`NAME=value`), and those
/// stored whose names are still listed (`NAME` alone keeps the value).
pub(crate) fn merge_secrets(text: &str, before: &[McpVar]) -> Vec<McpVar> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match line.split_once('=') {
            Some((name, value)) if !value.trim().is_empty() => {
                out.push(McpVar { name: name.trim().to_owned(), value: value.trim().to_owned(), secret: true, stored: false });
            }
            other => {
                let name = other.map_or(line, |(n, _)| n).trim().to_owned();
                if before.iter().any(|v| v.secret && v.name == name) {
                    out.push(McpVar { name, value: String::new(), secret: true, stored: true });
                }
            }
        }
    }
    out
}

fn open_server_dialog(app: Entity<AppState>, scope: Scope, editing: Option<McpServerConfig>, window: &mut Window, cx: &mut App) {
    let old_name = editing.as_ref().map(|s| s.name.clone());
    let server = editing.unwrap_or(McpServerConfig { enabled: true, ..Default::default() });
    let http = matches!(server.transport, McpTransport::Http { .. });
    let (target, args) = match &server.transport {
        McpTransport::Stdio { command, args, .. } => (command.clone(), super::agent_editor::join_args(args)),
        McpTransport::Http { url, .. } => (url.clone(), String::new()),
    };
    let before: Vec<McpVar> = server.transport.vars().to_vec();
    let secrets_text = before.iter().filter(|v| v.secret).map(|v| v.name.clone()).collect::<Vec<_>>().join("\n");
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("github").default_value(server.name.clone()));
    let target = cx.new(|cx| InputState::new(window, cx).placeholder("npx -y @modelcontextprotocol/server-github").default_value(target));
    let args = cx.new(|cx| InputState::new(window, cx).placeholder("--port 0").default_value(args));
    let vars = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).placeholder("NAME=value").default_value(format_vars(&before)));
    let secrets = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6).placeholder("API_TOKEN=…").default_value(secrets_text));
    let kind = Rc::new(std::cell::Cell::new(http));
    let focus = name.read(cx).focus_handle(cx);
    let title = if old_name.is_some() { "Edit MCP server" } else { "Add an MCP server" };
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let http = kind.get();
        let typed = name.read(cx).value().trim().to_owned();
        let taken = {
            let prefs = current(&app, cx);
            servers_in(&prefs, scope).iter().any(|s| s.name == typed && Some(&s.name) != old_name.as_ref())
        };
        let problem = if typed.is_empty() {
            None
        } else if !is_server_name(&typed) {
            Some("Use letters, digits, - and _ only.")
        } else if taken {
            Some("A server with this name exists.")
        } else {
            None
        };
        let target_text = target.read(cx).value().trim().to_owned();
        let ready = !typed.is_empty() && problem.is_none() && !target_text.is_empty() && (!http || target_text.starts_with("http://") || target_text.starts_with("https://"));
        let field = |label: &'static str, child: AnyElement, help: Option<&'static str>| {
            v_flex()
                .gap_1p5()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
                .child(child)
                .when_some(help, |el, help| el.child(div().text_xs().text_color(theme.muted_foreground).child(help)))
        };
        let kind_toggle = {
            let kind = kind.clone();
            h_flex().gap_1().children([(false, "Program"), (true, "HTTP")].map(|(value, label)| {
                let kind = kind.clone();
                Button::new(SharedString::from(format!("mcp-kind-{label}")))
                    .small()
                    .label(label)
                    .map(|b| if value == http { b.primary() } else { b.outline() })
                    .on_click(move |_, window, _| {
                        kind.set(value);
                        window.refresh();
                    })
            }))
        };
        let (name, target, args, vars, secrets, app, old_name, before) =
            (name.clone(), target.clone(), args.clone(), vars.clone(), secrets.clone(), app.clone(), old_name.clone(), before.clone());
        dialog
            .title(title)
            .w(px(520.))
            .child(
                v_flex()
                    .gap_3()
                    .child(field("Name", Input::new(&name).into_any_element(), problem.or(Some("How agents know it, as in mcp__github__…"))))
                    .child(field("Kind", kind_toggle.into_any_element(), None))
                    .child(field(
                        if http { "Address" } else { "Command" },
                        Input::new(&target).into_any_element(),
                        Some(if http { "The server’s streamable HTTP address." } else { "A program on the host, found on PATH or by its path." }),
                    ))
                    .when(!http, |el| el.child(field("Arguments", Input::new(&args).into_any_element(), None)))
                    .child(field(
                        if http { "Headers" } else { "Environment" },
                        div().font_family(theme.mono_font_family.clone()).child(Textarea::new(&vars)).into_any_element(),
                        Some("One NAME=value per line."),
                    ))
                    .child(field(
                        "Secrets",
                        div().font_family(theme.mono_font_family.clone()).child(Textarea::new(&secrets)).into_any_element(),
                        Some("NAME=value lines kept in the system keychain, never in settings. A NAME alone keeps the value already stored."),
                    )),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("mcp-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("mcp-save").primary().label(if old_name.is_some() { "Save" } else { "Add server" }).disabled(!ready))),
            )
            .on_ok({
                let kind = kind.clone();
                move |_, _, cx| {
                    let server_name = name.read(cx).value().trim().to_owned();
                    let target_text = target.read(cx).value().trim().to_owned();
                    if server_name.is_empty() || target_text.is_empty() {
                        return false;
                    }
                    let mut all = parse_vars(&vars.read(cx).value(), false);
                    all.extend(merge_secrets(&secrets.read(cx).value(), &before));
                    let transport = if kind.get() {
                        McpTransport::Http { url: target_text, headers: all }
                    } else {
                        McpTransport::Stdio { command: target_text, args: super::agent_editor::split_args(&args.read(cx).value()), env: all }
                    };
                    let server = McpServerConfig { name: server_name, enabled: true, transport };
                    let old = old_name.clone();
                    edit(&app, cx, move |p| put_server(p, scope, old.as_deref(), server));
                    true
                }
            })
    });
    window.focus(&focus, cx);
}

fn confirm_remove_server(app: Entity<AppState>, scope: Scope, name: String, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (app, name) = (app.clone(), name.clone());
        alert
            .title(format!("Remove “{name}”?"))
            .description("Agent sessions started from now on no longer get it. Its secrets are deleted from the keychain.")
            .confirm()
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                let name = name.clone();
                edit(&app, cx, move |p| remove_server(p, scope, &name));
                true
            })
    });
}

fn servers_list(app: &Entity<AppState>, scope: Scope, cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let prefs = current(app, cx);
    let servers = servers_in(&prefs, scope);
    let prefix = match scope {
        Scope::Host => "host".to_owned(),
        Scope::Project(p) => format!("p{}", p.0),
    };
    let add_app = app.clone();
    v_flex()
        .w_full()
        .gap_1()
        .when(servers.is_empty(), |el| el.child(div().text_sm().text_color(theme.muted_foreground).child("No servers yet.")))
        .children(servers.into_iter().map(|server| {
            let key = format!("{prefix}-{}", server.name);
            let secrets = server.transport.vars().iter().filter(|v| v.secret).count();
            let detail = match secrets {
                0 => server.transport.summary(),
                n => format!("{} · {n} secret{}", server.transport.summary(), if n == 1 { "" } else { "s" }),
            };
            let (toggle_app, edit_app, remove_app) = (app.clone(), app.clone(), app.clone());
            let (toggle_name, edit_server, remove_name) = (server.name.clone(), server.clone(), server.name.clone());
            h_flex()
                .id(SharedString::from(format!("mcp-row-{key}")))
                .gap_2()
                .px_1()
                .py_0p5()
                .rounded(theme.radius)
                .hover(|s| s.bg(theme.muted))
                .child(Icon::new(if matches!(server.transport, McpTransport::Http { .. }) { Lucide::Globe } else { Lucide::Terminal }).xsmall().text_color(theme.muted_foreground))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().child(server.name.clone()))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(detail)),
                )
                .child(
                    Button::new(SharedString::from(format!("mcp-edit-{key}")))
                        .ghost()
                        .xsmall()
                        .icon(Lucide::Pencil)
                        .tooltip("Edit")
                        .on_click(move |_, window, cx| open_server_dialog(edit_app.clone(), scope, Some(edit_server.clone()), window, cx)),
                )
                .child(
                    Button::new(SharedString::from(format!("mcp-remove-{key}")))
                        .ghost()
                        .xsmall()
                        .icon(Lucide::Trash)
                        .tooltip("Remove")
                        .on_click(move |_, window, cx| confirm_remove_server(remove_app.clone(), scope, remove_name.clone(), window, cx)),
                )
                .child(
                    Switch::new(SharedString::from(format!("mcp-on-{key}")))
                        .checked(server.enabled)
                        .small()
                        .on_click(move |on: &bool, _, cx| {
                            let (on, name) = (*on, toggle_name.clone());
                            edit(&toggle_app, cx, move |p| match scope {
                                Scope::Host => p.mcp_servers.iter_mut().filter(|s| s.name == name).for_each(|s| s.enabled = on),
                                Scope::Project(id) => p.project_mut(id).mcp_servers.iter_mut().filter(|s| s.name == name).for_each(|s| s.enabled = on),
                            })
                        }),
                )
        }))
        .child(
            h_flex().pt_1().child(
                Button::new(SharedString::from(format!("mcp-add-{prefix}")))
                    .outline()
                    .small()
                    .icon(IconName::Plus)
                    .label("Add server…")
                    .on_click(move |_, window, cx| open_server_dialog(add_app.clone(), scope, None, window, cx)),
            ),
        )
        .into_any_element()
}

/// A multi-line field kept in step with the preferences.
fn lines_field(
    app: &Entity<AppState>,
    key: impl Fn(&App) -> String + 'static,
    placeholder: &'static str,
    value: impl Fn(&AgentPrefs) -> String + 'static,
    set: impl Fn(&mut AgentPrefs, &str) + 'static,
) -> SettingField<SharedString> {
    struct Area {
        input: Entity<TextareaState>,
        _change: Subscription,
    }
    let (app, value, set) = (app.clone(), Rc::new(value), Rc::new(set));
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let now = value(&current(&app, cx));
        let state = window.use_keyed_state(SharedString::from(format!("agent-prefs-{}", key(cx))), cx, {
            let (app, set, now) = (app.clone(), set.clone(), now.clone());
            move |window, cx| {
                let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 10).placeholder(placeholder).default_value(now));
                let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        let set = set.clone();
                        edit(&app, cx, move |p| set(p, &text));
                    }
                });
                Area { input, _change }
            }
        });
        let input = state.read(cx).input.clone();
        let focused = input.read(cx).presentation().focus_handle().is_focused(window);
        // Another client's edit shows unless this field is being typed in.
        let shown_value = input.read(cx).value().to_string();
        if !focused && normalize_lines(&shown_value) != normalize_lines(&now) {
            input.update(cx, |input, cx| input.set_value(now.clone(), window, cx));
        }
        div().w_full().font_family(cx.theme().mono_font_family.clone()).child(Textarea::new(&input).disabled(options.is_disabled())).into_any_element()
    })
}

fn normalize_lines(text: &str) -> Vec<String> {
    text.lines().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect()
}

/// Skill names from lines, without `/` or `$`.
pub(crate) fn skill_names(text: &str) -> Vec<String> {
    text.lines().map(|l| l.trim().trim_start_matches(['/', '$']).to_owned()).filter(|l| !l.is_empty()).collect()
}

/// The MCP servers and hidden skills of every session, for the Agents page.
pub(super) fn tools_groups(app: &Entity<AppState>) -> Vec<SettingGroup> {
    let list_app = app.clone();
    vec![
        SettingGroup::new()
            .title("MCP servers")
            .description("Added to every agent session on this host, beside each agent’s own configuration, which Orbit never edits. Projects can switch them off or add their own.")
            .item(
                SettingItem::new("Servers", SettingField::<SharedString>::render(move |_, _, cx| servers_list(&list_app, Scope::Host, cx)))
                    .layout(Axis::Vertical)
                    .keywords(["mcp", "server", "tools", "model context protocol"]),
            ),
        SettingGroup::new().title("Skills").item(
            SettingItem::new(
                "Hidden skills",
                lines_field(app, |_| "skills-host".into(), "deploy\nreview-pr", |p| p.disabled_skills.join("\n"), |p, text| p.disabled_skills = skill_names(text)),
            )
            .layout(Axis::Vertical)
            .description("One skill name per line. Claude Code and Codex don’t offer them to the model; every agent’s slash and $ menus leave them out. Projects can show them again.")
            .keywords(["skills", "slash", "commands", "hide", "disable"]),
        ),
    ]
}

// ── Projects ─────────────────────────────────────────────────────────────

/// The selected project's agent preferences, for Settings › Projects.
pub(crate) fn project_group(app: &Entity<AppState>, project: Option<ProjectId>, cx: &App) -> SettingGroup {
    let none = project.is_none();
    let id = project.unwrap_or_default();
    let state = app.read(cx).state();
    let instances: Vec<(String, String)> =
        state.providers.iter().filter(|p| p.installed).map(|p| (p.instance_id().to_owned(), p.display_name().to_owned())).collect();
    let host_servers: Vec<String> = state.agent_prefs.prefs.mcp_servers.iter().map(|s| s.name.clone()).collect();
    let mut group = SettingGroup::new()
        .title("Agents in this project")
        .description("Overrides of Settings › Agents and General for this project only.");
    let (agents_app, fallback_app, fallback_reset, fallback_dirty) = (app.clone(), app.clone(), app.clone(), app.clone());
    group = group.item(
        SettingItem::new(
            "Agents",
            SettingField::<SharedString>::render(move |options: &RenderOptions, _, cx| {
                let prefs = current(&agents_app, cx);
                let theme = cx.theme().clone();
                v_flex()
                    .w_full()
                    .gap_0p5()
                    .when(instances.is_empty(), |el| el.child(div().text_sm().text_color(theme.muted_foreground).child("No agent is installed.")))
                    .children(instances.iter().map(|(instance, name)| {
                        let on = prefs.provider_enabled(Some(id), instance);
                        let (app, instance) = (agents_app.clone(), instance.clone());
                        h_flex()
                            .gap_2()
                            .px_1()
                            .py_0p5()
                            .child(div().flex_1().text_sm().child(name.clone()))
                            .child(
                                Switch::new(SharedString::from(format!("project-agent-{}-{instance}", id.0)))
                                    .checked(on)
                                    .small()
                                    .disabled(options.is_disabled())
                                    .on_click(move |on: &bool, _, cx| {
                                        let (on, instance) = (*on, instance.clone());
                                        edit(&app, cx, move |p| {
                                            let own = p.project_mut(id);
                                            own.disabled_providers.retain(|i| *i != instance);
                                            if !on {
                                                own.disabled_providers.push(instance);
                                            }
                                        })
                                    }),
                            )
                    }))
                    .into_any_element()
            }),
        )
        .layout(Axis::Vertical)
        .description("New turns don’t start on an agent switched off here; turns already running finish. New threads take the fallback model instead.")
        .keywords(["provider", "agent", "disable", "project"])
        .disabled(none),
    );
    group = group.item(
        SettingItem::new(
            "Fallback model",
            SettingField::<SharedString>::render(move |options: &RenderOptions, _, cx| {
                let app = fallback_app.clone();
                let chosen = current(&app, cx).project(id).and_then(|p| p.fallback_model.clone());
                let pick: PickModel = Rc::new(move |config, cx| {
                    edit(&app, cx, |p| p.project_mut(id).fallback_model = config.map(|c| ThreadConfig { access: Access::default(), ..c }))
                });
                model_menu(SharedString::from(format!("project-fallback-{}", id.0)), &fallback_app, chosen, "As in Settings › General", options.is_disabled(), cx, pick)
            })
            .on_reset(
                move |cx| current(&fallback_dirty, cx).project(id).is_some_and(|p| p.fallback_model.is_some()),
                move |_, cx| edit(&fallback_reset, cx, |p| p.project_mut(id).fallback_model = None),
            ),
        )
        .description("What a new thread here starts on when its agent is out of usage or switched off.")
        .keywords(["fallback", "model", "usage", "limit"])
        .disabled(none),
    );
    let switches_app = app.clone();
    group = group.item(
        SettingItem::new(
            "Servers from Settings › Agents",
            SettingField::<SharedString>::render(move |options: &RenderOptions, _, cx| {
                let prefs = current(&switches_app, cx);
                let theme = cx.theme().clone();
                v_flex()
                    .w_full()
                    .gap_0p5()
                    .when(host_servers.is_empty(), |el| el.child(div().text_sm().text_color(theme.muted_foreground).child("None set up.")))
                    .children(host_servers.iter().map(|name| {
                        let host_on = prefs.mcp_servers.iter().any(|s| s.name == *name && s.enabled);
                        let own = prefs.project(id).and_then(|p| p.mcp_servers.iter().find(|o| o.name == *name && o.transport.is_none())).map(|o| o.enabled);
                        let (app, name) = (switches_app.clone(), name.clone());
                        h_flex()
                            .gap_2()
                            .px_1()
                            .py_0p5()
                            .child(div().flex_1().text_sm().child(name.clone()))
                            .child(
                                Switch::new(SharedString::from(format!("project-mcp-{}-{name}", id.0)))
                                    .checked(own.unwrap_or(host_on))
                                    .small()
                                    .disabled(options.is_disabled())
                                    .on_click(move |on: &bool, _, cx| {
                                        let (on, name) = (*on, name.clone());
                                        edit(&app, cx, move |p| {
                                            let host_on = p.mcp_servers.iter().any(|s| s.name == name && s.enabled);
                                            let own = &mut p.project_mut(id).mcp_servers;
                                            own.retain(|o| !(o.name == name && o.transport.is_none()));
                                            // Only a difference from the host is kept.
                                            if on != host_on {
                                                own.push(McpServerOverride { name, enabled: on, transport: None });
                                            }
                                        })
                                    }),
                            )
                    }))
                    .into_any_element()
            }),
        )
        .layout(Axis::Vertical)
        .keywords(["mcp", "server", "project"])
        .disabled(none),
    );
    let own_app = app.clone();
    group = group.item(
        SettingItem::new(
            "This project’s servers",
            SettingField::<SharedString>::render(move |_, _, cx| match project {
                Some(p) => servers_list(&own_app, Scope::Project(p), cx),
                None => div().into_any_element(),
            }),
        )
        .layout(Axis::Vertical)
        .description("Added to sessions in this project only. One with the name of a server from Settings › Agents replaces it here.")
        .keywords(["mcp", "server", "project"])
        .disabled(none),
    );
    let key = move |_: &App| format!("skills-{}", id.0);
    group.items([
        SettingItem::new(
            "Hide skills here",
            lines_field(app, key, "deploy", move |p| skills_of(p, id, true), move |p, text| set_skills(p, id, true, text)),
        )
        .layout(Axis::Vertical)
        .description("One skill name per line, hidden in this project on top of Settings › Agents.")
        .keywords(["skills", "hide", "project"])
        .disabled(none),
        SettingItem::new(
            "Show skills here",
            lines_field(app, move |_| format!("skills-shown-{}", id.0), "review-pr", move |p| skills_of(p, id, false), move |p, text| set_skills(p, id, false, text)),
        )
        .layout(Axis::Vertical)
        .description("Skills Settings › Agents hides that this project shows.")
        .keywords(["skills", "show", "project"])
        .disabled(none),
    ])
}

fn skills_of(prefs: &AgentPrefs, project: ProjectId, hidden: bool) -> String {
    prefs.project(project).map(|p| p.skills.iter().filter(|(_, h)| *h == hidden).map(|(n, _)| n.clone()).collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

fn set_skills(prefs: &mut AgentPrefs, project: ProjectId, hidden: bool, text: &str) {
    let own = prefs.project_mut(project);
    own.skills.retain(|(_, h)| *h != hidden);
    own.skills.extend(skill_names(text).into_iter().map(|n| (n, hidden)));
}

// ── Claude Code › Idle compaction ────────────────────────────────────────

fn idle_key(mode: IdleCompaction) -> &'static str {
    match mode {
        IdleCompaction::OnReturn => "return",
        IdleCompaction::BeforeCacheExpires => "cache",
        IdleCompaction::Off => "off",
    }
}

/// When an idle Claude Code thread is compacted, for its agent card.
pub(super) fn idle_compaction_item(app: &Entity<AppState>) -> SettingItem {
    let (get_app, set_app) = (app.clone(), app.clone());
    SettingItem::new(
        "Idle compaction",
        SettingField::dropdown(
            IdleCompaction::ALL.into_iter().map(|m| (idle_key(m).into(), m.label().into())).collect(),
            move |cx| idle_key(current(&get_app, cx).idle_compaction).into(),
            move |v: SharedString, cx| {
                let mode = IdleCompaction::ALL.into_iter().find(|m| idle_key(*m) == v.as_ref()).unwrap_or_default();
                edit(&set_app, cx, move |p| p.idle_compaction = mode)
            },
        )
        .default_value(SharedString::from(idle_key(IdleCompaction::default()))),
    )
    .description(
        "A thread left with more than 200,000 tokens of context: When you return, the composer offers to compact it before your next message once its cache has expired; \
         Before the cache expires, Orbit sends /compact two minutes before the prompt cache runs out (an hour on a plan, \
         five minutes with an API key), while it is still cheap. For every Claude Code agent on this host.",
    )
    .keywords(["compact", "idle", "cache", "context", "compaction"])
}

// ── Hosts ────────────────────────────────────────────────────────────────

/// The Lucide icon drawn for a host icon.
pub(crate) fn host_icon(icon: HostIcon) -> Lucide {
    match icon {
        HostIcon::Server => Lucide::Server,
        HostIcon::Cloud => Lucide::Cloud,
        HostIcon::Linux => Lucide::Terminal,
        HostIcon::Desktop => Lucide::Monitor,
        HostIcon::Laptop => Lucide::Laptop,
        HostIcon::MacMini => Lucide::Square,
        HostIcon::MacStudio => Lucide::PcCase,
    }
}

/// The host's icon, for Settings › Hosts.
pub(crate) fn host_icon_item(app: &Entity<AppState>) -> SettingItem {
    let (pick_app, reset_app, dirty_app) = (app.clone(), app.clone(), app.clone());
    SettingItem::new(
        "Icon",
        SettingField::<SharedString>::render(move |options: &RenderOptions, _, cx| {
            let chosen = current(&pick_app, cx).host_icon;
            let label = chosen.map_or("Drawn from its name", HostIcon::label);
            let app = pick_app.clone();
            Button::new("host-icon")
                .outline()
                .small()
                .when_some(chosen, |b, icon| b.icon(Icon::new(host_icon(icon))))
                .label(label)
                .dropdown_caret(true)
                .disabled(options.is_disabled())
                .dropdown_menu(move |mut menu, _, _| {
                    let none = app.clone();
                    menu = menu.item(PopupMenuItem::new("Drawn from its name").checked(chosen.is_none()).on_click(move |_, _, cx| edit(&none, cx, |p| p.host_icon = None)));
                    menu = menu.separator();
                    for icon in HostIcon::ALL {
                        let app = app.clone();
                        menu = menu.item(
                            PopupMenuItem::new(icon.label())
                                .icon(host_icon(icon))
                                .checked(chosen == Some(icon))
                                .on_click(move |_, _, cx| edit(&app, cx, |p| p.host_icon = Some(icon))),
                        );
                    }
                    menu
                })
                .into_any_element()
        })
        .on_reset(move |cx| current(&dirty_app, cx).host_icon.is_some(), move |_, cx| edit(&reset_app, cx, |p| p.host_icon = None)),
    )
    .description("What this host is drawn as in the host switcher and the title bar, on every computer that connects to it.")
    .keywords(["icon", "host", "machine", "environment", "server", "laptop"])
}

#[cfg(test)]
mod tests {
    use super::{merge_secrets, parse_vars, skill_names};
    use orbit_proto::McpVar;

    #[test]
    fn variables_and_headers_are_read_from_lines() {
        let vars = parse_vars("A=1\n  Authorization: Bearer x \n\nbad line\n=nameless", false);
        let pairs: Vec<(&str, &str)> = vars.iter().map(|v| (v.name.as_str(), v.value.as_str())).collect();
        assert_eq!(pairs, [("A", "1"), ("Authorization", "Bearer x")]);
    }

    #[test]
    fn a_secret_named_alone_keeps_its_stored_value() {
        let before = vec![McpVar { name: "TOKEN".into(), value: String::new(), secret: true, stored: true }];
        let after = merge_secrets("TOKEN\nNEW=abc\nGONE", &before);
        assert_eq!(after.len(), 2);
        assert_eq!((after[0].name.as_str(), after[0].value.as_str(), after[0].stored), ("TOKEN", "", true));
        assert_eq!((after[1].name.as_str(), after[1].value.as_str()), ("NEW", "abc"));
        assert!(merge_secrets("", &before).is_empty(), "a secret no longer listed goes");
    }

    #[test]
    fn skill_lines_drop_their_prefixes() {
        assert_eq!(skill_names(" /deploy\n$lint\n\n review "), ["deploy", "lint", "review"]);
    }
}
