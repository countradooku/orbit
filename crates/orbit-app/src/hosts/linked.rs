//! Linked machines: other Orbit hosts this one may hand work to (workflow
//! agent steps with `host`, agents' `orbit --host <name>`) and read threads
//! from, read-only. Settings › Hosts lists them with Unlink, and offers
//! "Link" for each saved computer reached by address. A linked machine's
//! thread opens in a read-only sheet ([`open_thread`]).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Placement, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::remote::HostKind;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};

#[derive(Default)]
struct LinkedModel {
    machines: Option<Vec<LinkedMachine>>,
    loading: bool,
    error: Option<String>,
}

impl Global for LinkedModel {}

fn model(cx: &mut App) -> &mut LinkedModel {
    if !cx.has_global::<LinkedModel>() {
        cx.set_global(LinkedModel::default());
    }
    cx.global_mut::<LinkedModel>()
}

fn send(app: &Entity<AppState>, command: HostCommand, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Host(command), cx));
    model(cx).loading = true;
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let m = model(cx);
            m.loading = false;
            match result {
                Ok(Reply::Host(HostReply::Linked(list))) => {
                    m.machines = Some(list);
                    m.error = None;
                }
                Ok(_) => m.machines = Some(Vec::new()),
                Err(e) => {
                    m.machines.get_or_insert_default();
                    m.error = Some(e);
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// A machine name from a computer's label: letters, digits, `-` and `_`.
pub fn machine_name(label: &str) -> String {
    let name: String = label
        .trim()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .to_lowercase();
    if name.is_empty() { "machine".to_owned() } else { name.chars().take(40).collect() }
}

fn list(app: &Entity<AppState>, cx: &mut App) -> AnyElement {
    if model(cx).machines.is_none() && !model(cx).loading {
        send(app, HostCommand::Linked, cx);
    }
    let theme = cx.theme().clone();
    let now = now_ms();
    let linked = model(cx).machines.clone().unwrap_or_default();
    let error = model(cx).error.clone();
    let on = crate::settings::get(cx).labs.linked_environments;
    // Saved computers reached by address, not linked yet (by address).
    let candidates: Vec<(String, String, String)> = if !on { Vec::new() } else { app
        .read(cx)
        .hosts()
        .hosts
        .iter()
        .filter_map(|e| match &e.kind {
            HostKind::Url { url, token } if !linked.iter().any(|m| m.address == *url) => Some((machine_name(&e.label()), url.clone(), token.clone())),
            _ => None,
        })
        .collect() };
    let rows = linked.into_iter().map(|m| {
        let (app, name) = (app.clone(), m.name.clone());
        h_flex()
            .gap_3()
            .py_1()
            .child(Icon::new(Lucide::Link).small().text_color(theme.muted_foreground))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(m.name.clone()))
                    .child(div().truncate().text_xs().text_color(theme.muted_foreground).child(format!(
                        "{} · linked {}",
                        orbit_net::noise::split_key(&m.address).0,
                        crate::format::relative_time(m.linked_ms, now)
                    ))),
            )
            .child(
                Button::new(SharedString::from(format!("linked-unlink-{}", m.name)))
                    .small()
                    .ghost()
                    .label("Unlink")
                    .on_click(move |_, _, cx| send(&app, HostCommand::Unlink { name: name.clone() }, cx)),
            )
    });
    let offers = candidates.into_iter().map(|(name, url, token)| {
        let app = app.clone();
        let label = format!("Link {name}");
        h_flex().child(
            Button::new(SharedString::from(format!("linked-link-{name}")))
                .small()
                .outline()
                .icon(IconName::Plus)
                .label(label)
                .tooltip(orbit_net::noise::split_key(&url).0.to_owned())
                .on_click(move |_, _, cx| send(&app, HostCommand::Link { name: name.clone(), address: url.clone(), token: token.clone() }, cx)),
        )
    });
    v_flex()
        .w_full()
        .gap_1()
        .when(!on, |list| {
            list.child(div().text_xs().text_color(theme.muted_foreground).child(
                "Linked environments are off: turn them on in Settings › General › Labs to link machines, hand them work \
                 and continue threads there.",
            ))
        })
        .children(rows)
        .child(h_flex().gap_1().flex_wrap().children(offers))
        .children(error.map(|e| div().text_xs().text_color(theme.danger).child(e)))
        .into_any_element()
}

pub fn group(app: &Entity<AppState>) -> SettingGroup {
    let app = app.clone();
    SettingGroup::new().title("Linked machines").item(
        SettingItem::new("Machines", SettingField::render(move |_, _, cx| list(&app, cx)))
            .layout(Axis::Vertical)
            .description(
                "The host shown here can hand work to these: a workflow step with host = \"<name>\", or an agent's \
                 `orbit --host <name>`. Their threads open here read-only.",
            )
            .keywords(["linked", "environment", "delegate", "machine", "link"]),
    )
}

/// Reads a linked machine's thread and shows it in a read-only sheet.
pub fn open_thread(app: &Entity<AppState>, machine: String, thread: String, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Host(HostCommand::LinkedThread { machine, thread }), cx));
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                Ok(Reply::Host(HostReply::LinkedThread(view))) => show(*view, window, cx),
                Ok(_) => {}
                Err(e) => window.push_notification(e, cx),
            });
        })
        .detach();
}

/// What a read-only view shows of an item: who and the text.
pub fn item_text(item: &Item) -> Option<(&'static str, String)> {
    match &item.body {
        ItemBody::User(m) => Some(("You", m.text.clone())),
        ItemBody::Assistant { text } => Some(("Agent", text.clone())),
        ItemBody::Tool(call) => Some(("Tool", call.title.clone())),
        _ => None,
    }
}

fn show(view: LinkedThreadView, window: &mut Window, cx: &mut App) {
    let title = format!("{} · on {}", view.thread.title, view.machine);
    let id = view.thread.id;
    window.open_sheet_at(Placement::Right, cx, move |sheet, _, cx| {
        let theme = cx.theme().clone();
        let rows = view.items.iter().filter_map(|item| {
            let (who, text) = item_text(item)?;
            Some(
                v_flex()
                    .gap_1()
                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(who))
                    .child(if who == "Tool" {
                        div().text_sm().text_color(theme.muted_foreground).child(text).into_any_element()
                    } else {
                        TextView::markdown(SharedString::from(format!("linked-{id}-{}", item.id)), text).selectable(true).into_any_element()
                    }),
            )
        });
        sheet
            .size(rems(44.))
            .resizable(true)
            .title(h_flex().gap_2().child(Icon::new(Lucide::Link).small()).child(title.clone()))
            .child(
                v_flex()
                    .id("linked-thread")
                    .size_full()
                    .overflow_y_scroll()
                    .gap_4()
                    .pb_4()
                    .child(div().text_xs().text_color(theme.muted_foreground).child(format!(
                        "Read-only: this thread runs on {}. Reply to it there.",
                        view.machine
                    )))
                    .children(rows),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::machine_name;

    #[test]
    fn computers_become_machine_names() {
        assert_eq!(machine_name("Studio Mac"), "studio-mac");
        assert_eq!(machine_name("10.0.0.2:7878"), "10-0-0-2-7878");
        assert_eq!(machine_name("  "), "machine");
    }
}
