//! Settings › Outside agents: the agents signed in to this host through
//! `orbit mcp` (their level, when they were last used, Revoke), signing a
//! new one in, and the milestone feed with its webhook subscriptions.
//!
//! Read from the engine when the page shows ([`OutsideCommand`]); a new
//! sign-in's command (with its token) is shown once, here, to copy.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::kit::{SettingField, SettingGroup, SettingItem, SettingPage};

pub(super) const PAGE_TITLE: &str = "Outside agents";

#[derive(Default)]
struct OutsideModel {
    grants: Option<Vec<AgentGrant>>,
    milestones: Vec<Milestone>,
    subscriptions: Vec<MilestoneSubscription>,
    loading: bool,
    level: AgentLevel,
    /// The sign-in just made: its app and the command that carries it.
    made: Option<(String, String)>,
    error: Option<String>,
    busy: bool,
}

impl Global for OutsideModel {}

fn app(cx: &App) -> Option<Entity<crate::app_state::AppState>> {
    cx.try_global::<super::SettingsModel>().map(|m| m.app().clone())
}

fn model(cx: &mut App) -> &mut OutsideModel {
    if !cx.has_global::<OutsideModel>() {
        cx.set_global(OutsideModel::default());
    }
    cx.global_mut::<OutsideModel>()
}

fn call(command: OutsideCommand, cx: &mut App, done: impl FnOnce(Result<OutsideReply, String>, &mut App) + 'static) {
    let Some(app) = app(cx) else { return };
    let task = app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Outside(command)), cx));
    cx.spawn(async move |cx| {
        let result = match task.await {
            Ok(Reply::Host(HostReply::Outside(reply))) => Ok(reply),
            Ok(Reply::Done) => Ok(OutsideReply::Grants(Vec::new())),
            Ok(_) => Err("This host’s engine is older and has no outside agents.".to_owned()),
            Err(e) => Err(e),
        };
        cx.update(|cx| {
            done(result, cx);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Reads sign-ins, the feed and subscriptions (once, and again on Refresh).
fn load(force: bool, cx: &mut App) {
    let m = model(cx);
    if (m.grants.is_some() && !force) || m.loading {
        return;
    }
    m.loading = true;
    call(OutsideCommand::Grants, cx, |r, cx| {
        let m = model(cx);
        m.loading = false;
        match r {
            Ok(OutsideReply::Grants(list)) => m.grants = Some(list),
            Ok(_) => {}
            Err(e) => {
                m.grants = Some(Vec::new());
                m.error = Some(e);
            }
        }
    });
    call(OutsideCommand::Milestones { after: 0, limit: 0 }, cx, |r, cx| {
        if let Ok(OutsideReply::Milestones { items, .. }) = r {
            model(cx).milestones = items.into_iter().rev().take(8).collect();
        }
    });
    call(OutsideCommand::Subscriptions, cx, |r, cx| {
        if let Ok(OutsideReply::Subscriptions(list)) = r {
            model(cx).subscriptions = list;
        }
    });
}

/// The command that registers `orbit mcp` with `client`, signed in.
pub fn command_for(client: &str, token: &str) -> String {
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("orbit"))).filter(|p| p.exists());
    let orbit = exe.map(|p| p.display().to_string()).unwrap_or_else(|| "orbit".to_owned());
    match client {
        "Codex" => format!("codex mcp add orbit -- {orbit} mcp --grant {token}"),
        "Claude Code" => format!("claude mcp add --scope user orbit -- {orbit} mcp --grant {token}"),
        _ => format!("{orbit} mcp --grant {token}"),
    }
}

fn sign_in(client: &'static str, cx: &mut App) {
    let level = model(cx).level;
    model(cx).busy = true;
    call(OutsideCommand::Grant { name: client.to_owned(), level }, cx, move |r, cx| {
        let m = model(cx);
        m.busy = false;
        match r {
            Ok(OutsideReply::Granted { grant, token }) => {
                m.made = Some((client.to_owned(), command_for(client, &token)));
                m.grants.get_or_insert_default().push(grant);
                m.error = None;
            }
            Ok(_) => {}
            Err(e) => m.error = Some(e),
        }
    });
}

fn revoke(id: String, cx: &mut App) {
    call(OutsideCommand::Revoke { id: id.clone() }, cx, move |r, cx| {
        let m = model(cx);
        match r {
            Ok(_) => {
                if let Some(list) = m.grants.as_mut() {
                    list.retain(|g| g.id != id);
                }
            }
            Err(e) => m.error = Some(e),
        }
    });
}

fn unsubscribe(id: String, cx: &mut App) {
    call(OutsideCommand::Unsubscribe { id: id.clone() }, cx, move |r, cx| {
        let m = model(cx);
        match r {
            Ok(_) => m.subscriptions.retain(|s| s.id != id),
            Err(e) => m.error = Some(e),
        }
    });
}

fn grants_list(cx: &mut App) -> AnyElement {
    load(false, cx);
    let theme = cx.theme().clone();
    let now = now_ms();
    let m = model(cx);
    let error = m.error.clone();
    let rows: Vec<AgentGrant> = m.grants.clone().unwrap_or_default();
    let loading = m.grants.is_none();
    let list = if loading {
        div().text_sm().text_color(theme.muted_foreground).child("Reading…").into_any_element()
    } else if rows.is_empty() {
        div().text_sm().text_color(theme.muted_foreground).child("No outside agent is signed in.").into_any_element()
    } else {
        v_flex()
            .gap_1()
            .children(rows.into_iter().map(|g| {
                let used = if g.last_used_ms == 0 { "never used".to_owned() } else { format!("used {}", crate::format::relative_time(g.last_used_ms, now)) };
                let id = g.id.clone();
                h_flex()
                    .gap_3()
                    .py_1()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().child(format!("{} · {}", g.name, g.level.label())))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(format!(
                                "{used} · expires {}",
                                crate::format::relative_time(g.expires_ms, now)
                            ))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("outside-revoke-{}", g.id)))
                            .small()
                            .ghost()
                            .label("Revoke")
                            .on_click(move |_, _, cx| revoke(id.clone(), cx)),
                    )
            }))
            .into_any_element()
    };
    v_flex()
        .gap_2()
        .w_full()
        .child(list)
        .children(error.map(|e| div().text_xs().text_color(theme.danger).child(e)))
        .into_any_element()
}

fn sign_in_form(cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let m = model(cx);
    let level = m.level;
    let busy = m.busy;
    let made = m.made.clone();
    let index = AgentLevel::ALL.iter().position(|l| *l == level).unwrap_or(0);
    let levels = TabBar::new("outside-level")
        .segmented()
        .small()
        .selected_index(index)
        .on_click(|ix: &usize, _, cx| {
            model(cx).level = AgentLevel::ALL[*ix];
            cx.refresh_windows();
        })
        .children(AgentLevel::ALL.iter().map(|l| Tab::new().label(l.label())));
    let button = |client: &'static str, label: &'static str| {
        Button::new(SharedString::from(format!("outside-sign-in-{label}")))
            .small()
            .outline()
            .label(label)
            .disabled(busy)
            .on_click(move |_, _, cx| sign_in(client, cx))
    };
    v_flex()
        .gap_2()
        .w_full()
        .child(levels)
        .child(div().text_xs().text_color(theme.muted_foreground).child(match level {
            AgentLevel::ReadOnly => "Reads projects, threads, providers, models and the milestone feed.",
            AgentLevel::Supervised => "Also starts, messages and stops threads whose agents ask before acting. No workflow runs, nothing that can't be undone.",
            AgentLevel::Full => "Everything Orbit's own tools can do, including workflow runs and agents that act without asking.",
        }))
        .child(h_flex().gap_1().child(button("Claude Code", "Claude Code")).child(button("Codex", "Codex")).child(button("Other app", "Other app")))
        .children(made.map(|(client, command)| {
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(theme.muted_foreground).child(format!("Run this once to sign {client} in. The sign-in shows only now:")))
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .py_1()
                                .rounded(theme.radius)
                                .bg(theme.muted)
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .child(command.clone()),
                        )
                        .child(Clipboard::new("outside-command-copy").value(command)),
                )
        }))
        .into_any_element()
}

fn feed(cx: &mut App) -> AnyElement {
    load(false, cx);
    let theme = cx.theme().clone();
    let now = now_ms();
    let m = model(cx);
    let milestones = m.milestones.clone();
    let subscriptions = m.subscriptions.clone();
    let latest = if milestones.is_empty() {
        div().text_sm().text_color(theme.muted_foreground).child("Nothing yet.").into_any_element()
    } else {
        v_flex()
            .gap_0p5()
            .children(milestones.into_iter().map(|ms| {
                h_flex()
                    .gap_3()
                    .text_xs()
                    .child(div().w(rems(5.5)).flex_none().text_color(theme.muted_foreground).child(crate::format::relative_time(ms.at_ms, now)))
                    .child(div().w(rems(9.)).flex_none().child(ms.kind.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(ms.title.clone()))
            }))
            .into_any_element()
    };
    let subs = v_flex().gap_1().children(subscriptions.into_iter().map(|s| {
        let id = s.id.clone();
        let note = if s.last_error.is_empty() { String::new() } else { format!(" · last post failed: {}", s.last_error) };
        h_flex()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_sm().child(s.url.clone()))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(format!(
                        "until {}{note}",
                        crate::format::relative_time(s.expires_ms, now)
                    ))),
            )
            .child(Button::new(SharedString::from(format!("outside-unsub-{}", s.id))).small().ghost().label("End").on_click(move |_, _, cx| unsubscribe(id.clone(), cx)))
    }));
    v_flex()
        .gap_2()
        .w_full()
        .child(latest)
        .child(subs)
        .child(h_flex().child(Button::new("outside-refresh").small().ghost().label("Refresh").on_click(|_, _, cx| load(true, cx))))
        .into_any_element()
}

pub(super) fn page() -> SettingPage {
    SettingPage::new(PAGE_TITLE)
        .description(
            "Other agents (Claude Code or Codex in a terminal, any MCP client) drive this host through `orbit mcp`. \
             Signed in, each one is held to its level; sign-ins last 30 days.",
        )
        .resettable(false)
        .groups([
            SettingGroup::new().title("Signed in").item(
                SettingItem::new("Agents", SettingField::render(|_, _, cx| grants_list(cx)))
                    .description("Revoking stops an agent at its next call.")
                    .keywords(["mcp", "outside", "sign-in", "revoke", "oauth", "token", "approval level"]),
            ),
            SettingGroup::new().title("Sign an agent in").item(
                SettingItem::new("Level", SettingField::render(|_, _, cx| sign_in_form(cx)))
                    .description("Pick what it may do, then the app. `orbit mcp install --level` does the same from a terminal.")
                    .keywords(["mcp", "install", "claude code", "codex", "read only", "supervised", "full access"]),
            ),
            SettingGroup::new().title("Milestone feed").item(
                SettingItem::new("Latest", SettingField::render(|_, _, cx| feed(cx)))
                    .description(
                        "The host keeps its latest 1,000 milestones for agents to poll (`orbit events list`) or have \
                         posted to a webhook (`orbit events subscribe`, leases up to an hour).",
                    )
                    .keywords(["events", "webhook", "subscribe", "feed", "milestones"]),
            ),
        ])
}

#[cfg(test)]
mod tests {
    use super::command_for;

    #[test]
    fn each_app_gets_its_own_command() {
        assert!(command_for("Claude Code", "t").starts_with("claude mcp add --scope user orbit -- "));
        assert!(command_for("Codex", "t").starts_with("codex mcp add orbit -- "));
        assert!(command_for("Other app", "t").ends_with("mcp --grant t"));
    }
}
