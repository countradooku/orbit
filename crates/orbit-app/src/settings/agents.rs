//! Settings › Agents: one card per agent instance (`super::cards`), then
//! the ways to add one: from the ACP registry or a custom ACP agent.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Icon, IconName, Sizable as _};
use gpui_kit::*;
use orbit_proto::*;

use super::kit::{SettingField, SettingGroup, SettingItem, SettingPage};
use super::{agent_editor, cards, get, nav};
use crate::app_state::AppState;
use crate::assets::Lucide;

pub(super) fn page(app: &Entity<AppState>, cx: &mut App) -> SettingPage {
    let (list, missing) = {
        let providers = &app.read(cx).state().providers;
        cards::cards(&get(cx).agents.instances, &|id| providers.iter().any(|p| p.instance_id() == id))
    };
    let groups: Vec<SettingGroup> = list.into_iter().map(|card| cards::group(app, card, cx)).collect();
    SettingPage::new(nav::AGENTS)
        .description("The agent CLIs Orbit runs. Each one switched on is offered in the model picker.")
        .resettable(false)
        .groups(groups)
        .group(super::agent_prefs::models_group(app, cx))
        .groups(super::agent_prefs::tools_groups(app))
        .group(more_group(app, missing))
}

/// Adding agents, looking for them again, and whether new versions are
/// looked for by themselves.
fn more_group(app: &Entity<AppState>, missing: Vec<String>) -> SettingGroup {
    let registry_app = app.clone();
    let check_app = app.clone();
    let update_all_app = app.clone();
    let (checks_app, set_checks_app) = (app.clone(), app.clone());
    let mut group = SettingGroup::new().title("More agents").items([
        SettingItem::new(
            "ACP registry",
            SettingField::render(move |_, window, cx| {
                debug_dialogs(&registry_app, window, cx);
                let app = registry_app.clone();
                Button::new("browse-acp-registry")
                    .outline()
                    .small()
                    .icon(Icon::new(Lucide::PackagePlus))
                    .label("Browse…")
                    .on_click(move |_, window, cx| super::providers::open_registry(app.clone(), window, cx))
            }),
        )
        .description("Agents that speak the Agent Client Protocol, listed at agentclientprotocol.com, added with one click.")
        .keywords(["acp", "registry", "agent", "add", "install", "goose"]),
        SettingItem::new(
            "Custom agent",
            SettingField::render(|_, _, _| {
                Button::new("add-custom-agent")
                    .outline()
                    .small()
                    .icon(IconName::Plus)
                    .label("Add…")
                    .on_click(|_, window, cx| agent_editor::add_custom_agent(window, cx))
            }),
        )
        .description("Any other program that speaks the Agent Client Protocol on its standard input and output.")
        .keywords(["acp", "custom", "agent", "add", "program", "instance"]),
    ]);
    if !missing.is_empty() {
        group = group.item(
            SettingItem::new("Also supported", SettingField::render(|_, _, _| div()))
                .description(format!("{}: each gets a card here once Orbit finds it installed.", list_names(&missing)))
                .keywords(missing),
        );
    }
    group.item(
        SettingItem::new(
            "Check for new versions",
            SettingField::switch(
                move |cx| auto_update_checks(super::providers::state(&checks_app, cx).as_ref()),
                move |on, cx| set_checks_app.read(cx).send(Command::Providers(ProvidersCommand::SetUpdateChecks { on })),
            ),
        )
        .description(
            "Asks npm and the ACP registry about once an hour whether your agents have newer versions. \
             Off, Orbit asks only when you click Check again.",
        )
        .keywords(["update", "version", "automatic", "npm", "registry", "network", "offline", "privacy"]),
    )
    .item(
        SettingItem::new(
            "Look for agents again",
            SettingField::render(move |_, _, _| {
                let app = check_app.clone();
                Button::new("check-agents")
                    .outline()
                    .small()
                    .icon(IconName::RefreshCw)
                    .label("Check again")
                    .on_click(move |_, window, cx| {
                        app.update(cx, |app, cx| {
                            app.run(Command::RefreshProviders, window, cx);
                            app.run(Command::Providers(ProvidersCommand::CheckUpdates { force: true }), window, cx);
                        })
                    })
            }),
        )
        .description("Orbit checks each agent and its account when it starts. Check again does it now, and looks for new versions too.")
        .keywords(["refresh", "probe", "status", "update", "version"]),
    )
    .item(
        SettingItem::new(
            "Update every agent",
            SettingField::render(move |_, _, cx| {
                let app = update_all_app.clone();
                let due = updates_due(super::providers::state(&app, cx).as_ref());
                Button::new("update-all-agents")
                    .outline()
                    .small()
                    .icon(Icon::new(Lucide::Download))
                    .label(if due == 0 { "Update all".to_owned() } else { format!("Update all ({due})") })
                    .disabled(due == 0)
                    .on_click(move |_, window, cx| super::providers::update_all(app.clone(), window, cx))
            }),
        )
        .description(
            "Updates every agent with a newer version. Registry agents move to the new version at once; \
             the others' updaters run one after another, each in a terminal you can watch from its card.",
        )
        .keywords(["update", "upgrade", "all", "version", "npm", "registry"]),
    )
}

/// Agents with a newer version that isn't being installed already.
fn updates_due(state: Option<&ProvidersState>) -> usize {
    state.map_or(0, |s| s.updates.iter().filter(|u| u.available() && u.running.is_none() && !u.queued).count())
}

/// Whether the engine checks for new versions by itself: on until the
/// engine says otherwise (its state not read yet reads as on, the default).
fn auto_update_checks(state: Option<&ProvidersState>) -> bool {
    state.is_none_or(|s| s.auto_update_checks)
}

/// "A, B and C".
fn list_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Debug builds: `ORBIT_DEBUG_AGENTS="dialog=registry"` (or `custom`)
/// opens that dialog once, for screenshots.
fn debug_dialogs(app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if !cfg!(debug_assertions) || DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    let Ok(spec) = std::env::var("ORBIT_DEBUG_AGENTS") else { return };
    let dialog = spec.split(';').find_map(|p| p.trim().strip_prefix("dialog=").map(str::to_owned));
    let app = app.clone();
    window.defer(cx, move |window, cx| match dialog.as_deref() {
        Some("registry") => super::providers::open_registry(app, window, cx),
        Some("custom") => agent_editor::add_custom_agent(window, cx),
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::list_names;

    #[test]
    fn update_checks_read_as_on_until_the_engine_says_otherwise() {
        use orbit_proto::ProvidersState;
        assert!(super::auto_update_checks(None));
        let state = |on| ProvidersState { auto_update_checks: on, ..Default::default() };
        assert!(super::auto_update_checks(Some(&state(true))));
        assert!(!super::auto_update_checks(Some(&state(false))));
    }

    #[test]
    fn names_read_as_a_list() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(list_names(&names(&["Grok"])), "Grok");
        assert_eq!(list_names(&names(&["Grok", "Kiro", "Goose"])), "Grok, Kiro and Goose");
    }
}
