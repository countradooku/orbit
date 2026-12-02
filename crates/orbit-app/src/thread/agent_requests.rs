//! Cards for what only the user can give the agent, raised with Orbit's
//! own agent tools: a secret value (`request_secret`) and a machine to link
//! (`request_link`).
//!
//! * A secret is typed in a dialog whose field is masked (it can be shown
//!   while typing). "Save in the keychain" keeps it on the host for the next
//!   request of the same name, which then offers "Use the saved value". The
//!   value goes to the waiting tool call only: the timeline records that it
//!   was shared.
//! * A machine is one of this computer's direct hosts or another address,
//!   with its pairing code. Agents of this thread then reach it with
//!   `--host <name>`.
//! * Both can be declined from the card.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::remote::HostKind;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;

/// The id of the provider choice that shares the saved value
/// (`orbit-core`'s `agent_tools::USE_SAVED`).
const USE_SAVED: &str = "saved";

/// A machine the user can link: its name and address, and the token this
/// computer already holds for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Machine {
    pub name: String,
    pub address: String,
    pub token: String,
}

/// This computer's direct hosts, which another host's agents can reach.
pub(crate) fn machines(hosts: &orbit_net::remote::HostsFile) -> Vec<Machine> {
    hosts
        .hosts
        .iter()
        .filter_map(|h| match &h.kind {
            HostKind::Url { url, token } => Some(Machine { name: machine_name(&h.label()), address: url.clone(), token: token.clone() }),
            _ => None,
        })
        .collect()
}

/// A name `--host` can take: letters, digits, `-`, `_` and `.`; anything
/// else becomes `-`.
pub(crate) fn machine_name(label: &str) -> String {
    let name: String = label
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let name = name.trim_matches('-').to_owned();
    if name.is_empty() { "machine".into() } else { name }
}

/// The card for a secret or link request; `None` for other kinds.
pub(crate) fn render(this: &ThreadView, weak: &WeakEntity<ThreadView>, request: &AgentRequest, from: Option<&str>, theme: &gpui_kit::component::Theme) -> Option<AnyElement> {
    let (icon, title, detail) = match &request.kind {
        RequestKind::Secret { name, prompt } => (Lucide::KeyRound, format!("The agent asks for {name}"), prompt.clone()),
        RequestKind::Link { machine, reason } => (
            Lucide::Link,
            if machine.is_empty() { "Link a machine to this host".to_owned() } else { format!("Link {machine} to this host") },
            if reason.is_empty() {
                "Agents here can then start, message and wait on threads there.".to_owned()
            } else {
                format!("{reason}\nAgents here can then start, message and wait on threads there.")
            },
        ),
        _ => return None,
    };
    let id = request.id;
    if let Some(decision) = request.resolution.as_ref().filter(|_| !this.debug_pending) {
        let declined = matches!(decision, Decision::Deny { .. } | Decision::Cancel);
        let label = match (&request.kind, declined) {
            (_, true) => "Declined",
            (RequestKind::Secret { .. }, false) => "Shared",
            (_, false) => "Linked",
        };
        return Some(
            h_flex()
                .mt_1()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(icon).xsmall())
                .child(div().flex_none().child(label))
                .child("·")
                .child(div().min_w_0().truncate().child(title))
                .into_any_element(),
        );
    }
    let sending = this.sending.contains(&id);
    let decline = {
        let weak = weak.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.decide(id, Decision::Deny { feedback: String::new() }, window, cx));
        }
    };
    let saved = request.choice(USE_SAVED).is_some();
    let primary: AnyElement = match &request.kind {
        RequestKind::Secret { name, .. } => {
            let (weak, name) = (weak.clone(), name.clone());
            Button::new(("secret-enter", id.0))
                .small()
                .primary()
                .icon(Lucide::KeyRound)
                .label("Enter value…")
                .disabled(sending)
                .on_click(move |_, window, cx| open_secret_dialog(weak.clone(), id, name.clone(), window, cx))
                .into_any_element()
        }
        _ => {
            let (weak, wanted) = (weak.clone(), if let RequestKind::Link { machine, .. } = &request.kind { machine.clone() } else { String::new() });
            Button::new(("link-choose", id.0))
                .small()
                .primary()
                .icon(Lucide::Link)
                .label("Choose machine…")
                .disabled(sending)
                .on_click(move |_, window, cx| open_link_dialog(weak.clone(), id, wanted.clone(), window, cx))
                .into_any_element()
        }
    };
    let use_saved = saved.then(|| {
        let weak = weak.clone();
        Button::new(("secret-saved", id.0)).small().outline().label("Use the saved value").disabled(sending).on_click(move |_, window, cx| {
            let _ = weak.update(cx, |this, cx| this.decide(id, Decision::Choose { id: USE_SAVED.into() }, window, cx));
        })
    });
    Some(
        v_flex()
            .id(("agent-request", id.0))
            .mt_3()
            .p_3()
            .gap_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.warning.opacity(0.55))
            .bg(theme.warning.opacity(0.06))
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(Icon::new(icon).small().text_color(theme.warning))
                    .child(div().min_w_0().child(title))
                    .when_some(from, |el, from| el.child(div().flex_none().text_xs().font_weight(FontWeight::NORMAL).text_color(theme.muted_foreground).child(format!("from {from}")))),
            )
            .when(!detail.trim().is_empty(), |el| el.child(div().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(detail)))
            .child(
                h_flex()
                    .gap_2()
                    .pt_1()
                    .child(div().text_xs().text_color(theme.muted_foreground).child(match &request.kind {
                        RequestKind::Secret { .. } => "The value goes to the agent’s tool call only, never into the thread.",
                        _ => "You can revoke it on that machine at any time.",
                    }))
                    .child(div().flex_1())
                    .child(Button::new(("agent-request-decline", id.0)).small().outline().label("Decline").disabled(sending).on_click(decline))
                    .children(use_saved)
                    .child(primary),
            )
            .into_any_element(),
    )
}

/// The masked field for a secret, with Save in the keychain.
fn open_secret_dialog(weak: WeakEntity<ThreadView>, id: RequestId, name: String, window: &mut Window, cx: &mut App) {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("Value").masked(true));
    let save = cx.new(|_| false);
    let focus = input.read(cx).focus_handle(cx);
    window.defer(cx, move |window, cx| window.focus(&focus, cx));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let (input, save) = (input.clone(), save.clone());
        let checked = *save.read(cx);
        let send = {
            let (weak, input, save) = (weak.clone(), input.clone(), save.clone());
            move |window: &mut Window, cx: &mut App| {
                let value = input.read(cx).value().to_string();
                if value.is_empty() {
                    return false;
                }
                let save = *save.read(cx);
                let _ = weak.update(cx, |this, cx| this.decide(id, Decision::Secret { value, save }, window, cx));
                true
            }
        };
        dialog
            .title(format!("Share {name}"))
            .w(px(440.))
            .child(
                v_flex()
                    .gap_3()
                    .child(Input::new(&input).mask_toggle())
                    .child(
                        Checkbox::new(("secret-save", id.0)).checked(checked).label("Save in this host’s keychain for the next request").on_click({
                            let save = save.clone();
                            move |on: &bool, _, cx| save.update(cx, |s, cx| {
                                *s = *on;
                                cx.notify();
                            })
                        }),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child("Only the agent’s waiting tool call receives the value.")),
            )
            .footer(
                DialogFooter::new()
                    .child(Button::new("secret-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("secret-share").primary().label("Share").on_click(move |_, window, cx| {
                        if send(window, cx) {
                            window.close_dialog(cx);
                        }
                    })),
            )
    });
}

/// The machine picker for a link request: a direct host of this computer,
/// or another address with its pairing code.
fn open_link_dialog(weak: WeakEntity<ThreadView>, id: RequestId, wanted: String, window: &mut Window, cx: &mut App) {
    let known = weak.upgrade().map(|v| machines(v.read(cx).app.read(cx).hosts())).unwrap_or_default();
    let first = known.iter().position(|m| m.name == machine_name(&wanted)).or(if known.is_empty() { None } else { Some(0) });
    let picked = cx.new(|_| first);
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name, for --host").default_value(machine_name(if wanted.is_empty() { "machine" } else { &wanted })));
    let address = cx.new(|cx| InputState::new(window, cx).placeholder("ws://studio.local:7420"));
    let code = cx.new(|cx| InputState::new(window, cx).placeholder("Paste the code").masked(true));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let choice = *picked.read(cx);
        let other = choice.is_none();
        let rows = known.iter().enumerate().map(|(ix, m)| {
            let picked = picked.clone();
            Radio::new(("link-machine", ix)).label(format!("{} · {}", m.name, m.address)).checked(choice == Some(ix)).on_click(move |_, _, cx| {
                picked.update(cx, |p, cx| {
                    *p = Some(ix);
                    cx.notify();
                })
            })
        });
        let another = {
            let picked = picked.clone();
            Radio::new("link-machine-other").label("Another address…").checked(other).on_click(move |_, _, cx| {
                picked.update(cx, |p, cx| {
                    *p = None;
                    cx.notify();
                })
            })
        };
        let link = {
            let (weak, known, picked, name, address, code) = (weak.clone(), known.clone(), picked.clone(), name.clone(), address.clone(), code.clone());
            move |window: &mut Window, cx: &mut App| {
                let decision = match *picked.read(cx) {
                    Some(ix) => {
                        let m = &known[ix];
                        Decision::Link { machine: m.name.clone(), address: m.address.clone(), code: m.token.clone() }
                    }
                    None => Decision::Link {
                        machine: machine_name(&name.read(cx).value()),
                        address: address.read(cx).value().trim().to_owned(),
                        code: code.read(cx).value().trim().to_owned(),
                    },
                };
                if matches!(&decision, Decision::Link { address, .. } if address.is_empty()) {
                    return false;
                }
                let _ = weak.update(cx, |this, cx| this.decide(id, decision, window, cx));
                true
            }
        };
        dialog
            .title("Link a machine")
            .w(px(480.))
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(
                        "Agents in this thread can then start, message and wait on threads there with --host and the name below.",
                    ))
                    .children(rows)
                    .child(another)
                    .when(other, |el| {
                        el.child(Input::new(&name).small()).child(Input::new(&address).small()).child(Input::new(&code).small().mask_toggle())
                    }),
            )
            .footer(
                DialogFooter::new()
                    .child(Button::new("link-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("link-use").primary().label("Link").on_click(move |_, window, cx| {
                        if link(window, cx) {
                            window.close_dialog(cx);
                        }
                    })),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_names_work_with_host() {
        assert_eq!(machine_name("Studio Mac"), "studio-mac");
        assert_eq!(machine_name("build.box:7420"), "build.box-7420");
        assert_eq!(machine_name("  "), "machine");
    }

    #[test]
    fn only_direct_hosts_can_be_linked() {
        let mut hosts = orbit_net::remote::HostsFile::default();
        hosts.hosts.push(orbit_net::remote::HostEntry::url("ws://studio.local:7420", "tok"));
        hosts.hosts.push(orbit_net::remote::HostEntry::wsl("Ubuntu"));
        let found = machines(&hosts);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].address, "ws://studio.local:7420");
        assert_eq!(found[0].token, "tok");
    }
}
