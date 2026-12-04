//! Settings › Usage: what happens when an account reaches its limit, the
//! 80 % and 95 % alerts, reading limits from the agents, and account pins.
//!
//! These settings are the engine's (`usage.bin`), read from the quota board
//! and saved through [`super::update_settings`].

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use crate::settings::kit::{NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_core::provider::presets;
use orbit_proto::*;

use super::{settings, update_settings};
use crate::app_state::AppState;

/// The page's name in Settings.
pub const PAGE_TITLE: &str = "Usage";

pub fn page(app: &Entity<AppState>, _: &mut App) -> SettingPage {
    let pins_app = app.clone();
    SettingPage::new(PAGE_TITLE).groups([
        SettingGroup::new().title("Limits").items([
            SettingItem::new("When an account reaches its limit", policy_field())
                .description(
                    "Ask offers another account in the thread; Automatically moves to the account with the most room and resends. Every move leaves a note.",
                )
                .keywords(["failover", "rate limit", "quota", "account", "switch"]),
            SettingItem::new(
                "Read limits from the agents",
                SettingField::switch(|cx| settings(cx).poll, |v, cx| update_settings(cx, |s| s.poll = v)).default_value(true),
            )
            .description(
                "While Orbit is in front, reads each Claude Code and Codex account’s limits. Off, only running threads report them.",
            )
            .keywords(["poll", "oauth", "rate limits", "quota"]),
        ]),
        SettingGroup::new()
            .title("Alerts")
            .description("Sent as Turn failed notifications, once per limit window.")
            .items([
                SettingItem::new(
                    "At 80% of a window",
                    SettingField::switch(|cx| settings(cx).alert_80, |v, cx| update_settings(cx, |s| s.alert_80 = v)).default_value(true),
                )
                .keywords(["alert", "notification", "quota"]),
                SettingItem::new(
                    "At 95% of a window",
                    SettingField::switch(|cx| settings(cx).alert_95, |v, cx| update_settings(cx, |s| s.alert_95 = v)).default_value(true),
                )
                .keywords(["alert", "notification", "quota"]),
            ]),
        SettingGroup::new().title("History").items([
            SettingItem::new(
                "Keep usage history",
                SettingField::number_input(
                    NumberFieldOptions { min: 0., max: 3650., step: 1. },
                    |cx| f64::from(crate::settings::get(cx).usage_history.retention_days),
                    |v, cx| crate::settings::update(cx, |s| s.usage_history.retention_days = v.clamp(0., 3650.).round() as u16),
                )
                .default_value(0.),
            )
            .description("Days of finished turns the Usage page keeps. 0 keeps everything.")
            .managed("usage_history.retention_days")
            .keywords(["retention", "history", "days", "ledger", "forget"]),
            SettingItem::new(
                "Leave out models",
                SettingField::text(
                    "gpt-5-mini, haiku",
                    false,
                    |cx| SharedString::from(crate::settings::get(cx).usage_history.hidden_models.join(", ")),
                    |v: SharedString, cx| {
                        let models: Vec<String> = v.split(',').map(|m| m.trim().to_owned()).filter(|m| !m.is_empty()).collect();
                        crate::settings::update(cx, |s| s.usage_history.hidden_models = models);
                    },
                )
                .default_value(SharedString::default()),
            )
            .description("Model IDs, separated by commas, left out of the Usage page’s totals and charts.")
            .keywords(["model filter", "exclude", "hide", "models"]),
        ]),
        SettingGroup::new()
            .title("Pinned accounts")
            .description("New threads of a pinned project, and runs of a pinned automation, start on its account and never move automatically.")
            .items([SettingItem::new("Projects and automations", SettingField::render(move |_, _, cx| pins(&pins_app, cx)))
                .layout(Axis::Vertical)
                .keywords(["pin", "account", "project", "automation"])]),
        SettingGroup::new()
            .title("Limit sources")
            .description(
                "Hubs that report other accounts’ limits, such as a CLIProxyAPI hub. Their accounts join the limit rings and the Usage page.",
            )
            // The section's title names the list; the row repeats nothing.
            .items([SettingItem::render(|_, _, cx| super::sources::list(cx))
                .titled("Sources")
                .keywords(["cliproxy", "cliproxyapi", "hub", "http", "quota", "limits", "external", "source"])]),
        SettingGroup::new()
            .title("Prices")
            .description(
                "Prices per million tokens that replace what an agent reports. Past turns are repriced too.",
            )
            .items([SettingItem::render(|_, _, cx| super::prices::list(cx))
                .titled("Model prices")
                .keywords(["price", "cost", "override", "alias", "map to", "model", "dollar"])]),
    ])
}

fn policy_field() -> SettingField<SharedString> {
    let options = FailoverPolicy::ALL.iter().enumerate().map(|(ix, p)| (SharedString::from(ix.to_string()), SharedString::from(p.label()))).collect();
    SettingField::dropdown(
        options,
        |cx| {
            let policy = settings(cx).failover;
            SharedString::from(FailoverPolicy::ALL.iter().position(|p| *p == policy).unwrap_or(0).to_string())
        },
        |picked: SharedString, cx| {
            if let Some(&policy) = picked.parse::<usize>().ok().and_then(|ix| FailoverPolicy::ALL.get(ix)) {
                update_settings(cx, |s| s.failover = policy);
            }
        },
    )
    .default_value(SharedString::from("0"))
}

/// Every project and automation, each with a menu of the accounts of the
/// agents that have them.
fn pins(app: &Entity<AppState>, cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let state = app.read(cx).state();
    let configured = &crate::settings::get(cx).agents.instances;
    // Accounts worth pinning to: instances of agents with plan limits.
    let accounts: Rc<Vec<(String, String)>> = Rc::new(
        presets::effective(configured)
            .into_iter()
            .filter(|(i, listed)| *listed && orbit_core::usage::readable(i.kind))
            .map(|(i, _)| {
                let name = state.providers.iter().find(|p| p.instance_id() == i.id).map(|p| p.display_name().to_owned());
                (i.id.clone(), name.unwrap_or_else(|| i.display_name().to_owned()))
            })
            .collect(),
    );
    let current = settings(cx);
    let hints = path_hints(state.projects.iter().map(|p| (p.name.as_str(), p.path.as_str())));
    let mut rows: Vec<(PinTarget, String, Option<String>)> =
        state.projects.iter().zip(hints).map(|(p, hint)| (PinTarget::Project(p.id), p.name.clone(), hint)).collect();
    rows.extend(state.automations.iter().map(|a| (PinTarget::Automation(a.id), format!("{} (automation)", a.spec.name), None)));
    if rows.is_empty() {
        return div().text_sm().text_color(theme.muted_foreground).child("Add a project to pin it to an account.").into_any_element();
    }
    v_flex()
        .w_full()
        .gap_1()
        .children(rows.into_iter().map(|(target, label, hint)| {
            let pinned = current.pin(target).map(str::to_owned);
            let shown = match &pinned {
                Some(id) => accounts.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone()).unwrap_or_else(|| id.clone()),
                None => "Any account".to_owned(),
            };
            let key = match target {
                PinTarget::Project(id) => format!("pin-project-{id}"),
                PinTarget::Automation(id) => format!("pin-automation-{id}"),
            };
            let accounts = accounts.clone();
            h_flex()
                .w_full()
                .gap_3()
                .text_sm()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(div().flex_shrink_0().max_w(relative(0.6)).truncate().child(label))
                        .children(hint.map(|hint| {
                            div().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(hint)
                        })),
                )
                .child(Button::new(SharedString::from(key)).outline().small().label(shown).dropdown_caret(true).dropdown_menu(
                    move |mut menu, _, _| {
                        menu = menu.item(
                            PopupMenuItem::new("Any account")
                                .checked(pinned.is_none())
                                .on_click(move |_, _, cx| update_settings(cx, |s| s.set_pin(target, None))),
                        );
                        menu = menu.separator();
                        for (id, name) in accounts.iter() {
                            let id = id.clone();
                            let checked = pinned.as_deref() == Some(id.as_str());
                            menu = menu.item(
                                PopupMenuItem::new(name.clone())
                                    .checked(checked)
                                    .on_click(move |_, _, cx| update_settings(cx, |s| s.set_pin(target, Some(id.clone())))),
                            );
                        }
                        menu
                    },
                ))
        }))
        .into_any_element()
}

/// For projects whose names collide, the last two parts of each one's path
/// (`work/shop`, `clients/shop`), so the rows can be told apart; `None` for
/// a name that is unique. In the order given.
fn path_hints<'a>(projects: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> Vec<Option<String>> {
    let names: Vec<&str> = projects.clone().map(|(name, _)| name).collect();
    projects
        .map(|(name, path)| {
            let collides = names.iter().filter(|n| n.eq_ignore_ascii_case(name)).count() > 1;
            collides.then(|| {
                let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
                parts[parts.len().saturating_sub(2)..].join("/")
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::path_hints;

    #[test]
    fn only_colliding_project_names_get_a_path_hint() {
        let projects = [
            ("shop", "/Users/me/work/shop"),
            ("shop", "/Users/me/clients/shop/"),
            ("Shop", r"C:\code\shop"),
            ("orbit", "/Users/me/orbit"),
        ];
        assert_eq!(
            path_hints(projects.into_iter()),
            vec![Some("work/shop".to_owned()), Some("clients/shop".to_owned()), Some("code/shop".to_owned()), None]
        );
        assert_eq!(path_hints([("shop", "/shop"), ("shop", "shop")].into_iter()), vec![Some("shop".to_owned()), Some("shop".to_owned())]);
    }
}
