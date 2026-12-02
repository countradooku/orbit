//! One place for every update: Settings › Updates lists, beside Orbit's
//! own, each agent CLI with a newer release and each host whose `orbitd`
//! is another version than this app, with Update (progress in the
//! updater's terminal, or the install dialog's steps; Update again
//! retries) and Later (hidden until a newer version comes out).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};

/// One thing that can update, besides Orbit itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Pending {
    Agent { instance: String, name: String, installed: String, latest: String },
    Host { id: String, label: String, version: String, active: bool, needs_install: bool },
}

impl Pending {
    /// What Later remembers: the thing and the version it hides.
    pub fn later_key(&self) -> String {
        match self {
            Pending::Agent { instance, latest, .. } => format!("agent:{instance}@{latest}"),
            Pending::Host { id, version, .. } => format!("host:{id}@{version}"),
        }
    }
}

/// The agents with a newer release, skipping what Later hid.
pub fn agents(state: &ProvidersState, names: &dyn Fn(&str) -> String, later: &[String]) -> Vec<Pending> {
    state
        .updates
        .iter()
        .filter(|u| u.available() || u.running.is_some())
        .map(|u| Pending::Agent {
            instance: u.instance.clone(),
            name: names(&u.instance),
            installed: u.installed.clone().unwrap_or_default(),
            latest: u.latest.clone().unwrap_or_default(),
        })
        .filter(|p| !later.contains(&p.later_key()))
        .collect()
}

fn later(cx: &App) -> Vec<String> {
    super::view::later_list(cx)
}

fn hide(key: String, cx: &mut App) {
    super::view::add_later(key, cx);
}

/// Every pending update, agents first.
fn pending(app: &Entity<AppState>, cx: &App) -> Vec<Pending> {
    let state = app.read(cx);
    let hidden = later(cx);
    let names = |instance: &str| {
        state
            .state()
            .providers
            .iter()
            .find(|p| p.instance_id() == instance)
            .map(|p| p.display_name().to_owned())
            .unwrap_or_else(|| instance.to_owned())
    };
    let mut out = state.state().provider_extras.as_ref().map(|s| agents(s, &names, &hidden)).unwrap_or_default();
    out.extend(
        state
            .host_versions()
            .into_iter()
            .filter(|h| h.version != super::VERSION)
            .map(|h| Pending::Host { id: h.id, label: h.label, version: h.version, active: h.active, needs_install: h.needs_install })
            .filter(|p| !hidden.contains(&p.later_key())),
    );
    out
}

/// The hosts this window reached whose `orbitd` is another version than
/// this app, skipping what Later hid (the composer's update banners).
pub fn hosts_behind(app: &Entity<AppState>, cx: &App) -> Vec<Pending> {
    pending(app, cx).into_iter().filter(|p| matches!(p, Pending::Host { .. })).collect()
}

/// Later: hides `item` until a newer version is out.
pub fn put_off(item: &Pending, cx: &mut App) {
    hide(item.later_key(), cx);
}

fn row(app: &Entity<AppState>, item: Pending, cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let key = item.later_key();
    let (title, detail, action): (String, String, Option<AnyElement>) = match &item {
        Pending::Agent { instance, name, installed, latest } => (
            name.clone(),
            if installed.is_empty() { format!("{latest} is out") } else { format!("{installed} → {latest}") },
            crate::settings::agent_update_button(app, instance, name, cx),
        ),
        Pending::Host { id, label, version, active, needs_install } => {
            let detail = if *needs_install {
                format!("orbitd from Orbit {version} can’t talk to this app; update it to connect")
            } else {
                format!("orbitd from Orbit {version}; this app is {}", super::VERSION)
            };
            let (app, id) = (app.clone(), SharedString::from(id.clone()));
            let button = if *active {
                Button::new(SharedString::from(format!("update-host-{id}")))
                    .outline()
                    .small()
                    .icon(Icon::new(Lucide::Download))
                    .label("Update orbitd…")
                    .on_click(move |_, window, cx| crate::hosts::install::open(&app, window, cx))
            } else {
                Button::new(SharedString::from(format!("show-host-{id}")))
                    .outline()
                    .small()
                    .label("Show host")
                    .tooltip("Switch to it; its page offers the update")
                    .on_click(move |_, window, cx| crate::hosts::switch_to(id.clone(), window, cx))
            };
            (label.clone(), detail, Some(button.into_any_element()))
        }
    };
    h_flex()
        .w_full()
        .gap_3()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().truncate().child(title))
                .child(div().text_xs().text_color(theme.muted_foreground).child(detail)),
        )
        .children(action)
        .child(
            Button::new(SharedString::from(format!("later-{key}")))
                .ghost()
                .small()
                .label("Later")
                .tooltip("Hide this until a newer version is out")
                .on_click(move |_, _, cx| hide(key.clone(), cx)),
        )
        .into_any_element()
}

/// Settings › Updates › Agents and hosts.
pub fn settings_group(app: &Entity<AppState>) -> SettingGroup {
    let app = app.clone();
    SettingGroup::new()
        .title("Agents and hosts")
        .description("Agent updates run their own updater in a terminal you can watch; a host’s orbitd is installed again from this version.")
        .item(
            SettingItem::new(
                "Available updates",
                SettingField::render(move |_, _, cx| {
                    let items = pending(&app, cx);
                    if items.is_empty() {
                        let text = "Every agent and host is up to date, as far as Orbit last checked.";
                        return div().text_sm().text_color(cx.theme().muted_foreground).child(text).into_any_element();
                    }
                    v_flex().w_full().gap_2().children(items.into_iter().map(|item| row(&app, item, cx))).into_any_element()
                }),
            )
            .layout(Axis::Vertical)
            .keywords(["agent", "cli", "host", "orbitd", "update", "upgrade", "later"]),
        )
}

#[cfg(test)]
mod tests {
    use super::{Pending, agents};
    use orbit_proto::{AgentUpdate, ProvidersState};

    #[test]
    fn agents_with_newer_releases_are_listed_unless_hidden_for_that_version() {
        let update = |instance: &str, installed: &str, latest: &str| AgentUpdate {
            instance: instance.into(),
            installed: Some(installed.into()),
            latest: Some(latest.into()),
            ..Default::default()
        };
        let state = ProvidersState {
            updates: vec![update("claude", "2.1.0", "2.2.0"), update("codex", "0.9.0", "0.9.0"), update("pi", "1.0.0", "1.1.0")],
            ..Default::default()
        };
        let names = |i: &str| i.to_uppercase();
        let listed = agents(&state, &names, &[]);
        assert_eq!(listed.len(), 2, "codex is current");
        assert_eq!(listed[0], Pending::Agent { instance: "claude".into(), name: "CLAUDE".into(), installed: "2.1.0".into(), latest: "2.2.0".into() });
        let later = vec![listed[0].later_key()];
        assert_eq!(agents(&state, &names, &later).len(), 1, "Later hides that version");
        let newer = ProvidersState { updates: vec![update("claude", "2.1.0", "2.3.0")], ..Default::default() };
        assert_eq!(agents(&newer, &names, &later).len(), 1, "a newer version shows again");
    }
}
