//! Settings › Agents: one section per agent CLI with its status, program
//! path, environment, secret variables and custom models, then the ACP
//! registry. [`page`] alone builds it, so a rebuild of the page
//! replaces this file and nothing else.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::kit::{RenderOptions, SettingField, SettingGroup, SettingItem, SettingPage};
use super::pages::path_field;
use super::{get, nav, update};
use crate::app_state::AppState;
use crate::assets::Lucide;

pub(super) fn page(app: &Entity<AppState>, cx: &App) -> SettingPage {
    SettingPage::new(nav::AGENTS)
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
    let detected = info.binary.clone().unwrap_or_else(|| program.to_owned());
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
            path_field(detected, move |cx| get(cx).provider(kind).binary.clone(), move |v, cx| {
                update(cx, |s| s.provider_mut(kind).binary = v)
            }),
        )
        .description(format!("Path to the {program} executable. Leave empty to find it automatically. {found}"))
        .keywords(["binary", "path", "executable", "cli"]),
        SettingItem::new("Environment", env_field(kind))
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
                    .on_click(move |_, window, cx| app.update(cx, |app, cx| app.run(Command::RefreshProviders, window, cx))),
            )
    })
}

struct EnvFieldState {
    input: Entity<TextareaState>,
    _change: Subscription,
}

/// `NAME=value` lines for one provider's environment.
fn env_field(kind: ProviderKind) -> SettingField<SharedString> {
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let env = get(cx).provider(kind).env;
        let state = window.use_keyed_state(SharedString::from(format!("agent-env-{}", kind as usize)), cx, {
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
