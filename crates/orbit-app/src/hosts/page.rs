//! Settings › Hosts: the hosts this window can show (their state, rename,
//! remove), adding one, and sharing this computer.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use crate::settings::kit::{SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::remote::{HostKind, LinkPhase};

use super::{dot, kind_icon, status_line};
use crate::app_state::AppState;
use crate::assets::Lucide;

/// The page's name in Settings.
pub const PAGE_TITLE: &str = "Hosts";

/// Opens Settings on this page.
pub fn open(window: &mut Window, cx: &mut App) {
    crate::settings::open_at(PAGE_TITLE, window, cx);
}

pub fn page(app: &Entity<AppState>, cx: &App) -> SettingPage {
    let list_app = app.clone();
    SettingPage::new(PAGE_TITLE).resettable(false).groups([
        SettingGroup::new()
            .description(
                "Computers this window shows threads from: this one, others over SSH, WSL distros, and computers \
                 shared with you. Switch at the foot of the sidebar; the others stay connected in the background.",
            )
            .item(
                SettingItem::new("Computers", SettingField::render(move |_, window, cx| hosts_list(&list_app, window, cx)))
                    .layout(Axis::Vertical)
                    .keywords(["remote", "ssh", "wsl", "server", "orbitd", "connection"]),
            )
            .item(crate::settings::agent_prefs::host_icon_item(app)),
        SettingGroup::new().title("Load balancing").item(
            SettingItem::new("How often each computer is picked", SettingField::render({
                let app = app.clone();
                move |_, _, cx| balance_list(&app, cx)
            }))
            .layout(Axis::Vertical)
            .description(
                "Run on › Least busy computer picks the connected computer with the most idle CPU and free memory, \
                 and fewest agents working, weighted by these.",
            )
            .keywords(["load balancing", "balance", "least busy", "cpu", "memory"]),
        ),
        super::linked::group(app),
        wsl_backend_group(app),
        super::guests::tailscale_group(app),
        super::ports::group(app, cx),
        super::share::group(app, cx),
        super::push::group(app, cx),
    ])
}

/// The WSL distros, read once for the "This computer runs on" choice.
#[derive(Default)]
struct Distros(Option<Vec<String>>, bool);

impl Global for Distros {}

/// Windows: where this computer's engine runs, natively or in a WSL
/// distro (`orbit_net::remote::LocalBackend`). Shown on Windows only.
fn wsl_backend_group(app: &Entity<AppState>) -> SettingGroup {
    let app = app.clone();
    SettingGroup::new().title("This computer").item(
        SettingItem::new("Runs Orbit’s engine", SettingField::render(move |_, _, cx| wsl_backend(&app, cx)))
            .layout(Axis::Vertical)
            .description(
                "On Windows, this computer’s threads can run in a WSL distro instead: Linux paths and tools, Orbit \
                 installed in the distro as for a WSL host. Takes effect when Orbit restarts.",
            )
            .keywords(["wsl", "linux", "distro", "backend", "windows", "engine"]),
    )
}

fn wsl_backend(app: &Entity<AppState>, cx: &mut App) -> AnyElement {
    use orbit_net::remote::LocalBackend;
    if !cfg!(windows) {
        return div().text_sm().text_color(cx.theme().muted_foreground).child("Natively. A WSL distro is a choice on Windows only.").into_any_element();
    }
    let distros = cx.default_global::<Distros>();
    if distros.0.is_none() && !distros.1 {
        distros.1 = true;
        let tools = app.read(cx).tools().clone();
        let list = cx.background_spawn(async move { orbit_net::remote::wsl::list(&tools) });
        cx.spawn(async move |cx| {
            let found = list.await;
            cx.update(|cx| {
                *cx.default_global::<Distros>() = Distros(Some(found), false);
                cx.refresh_windows();
            });
        })
        .detach();
    }
    let distros = cx.default_global::<Distros>().0.clone().unwrap_or_default();
    let current = app.read(cx).hosts().local_backend.clone();
    let mut choices = vec![(LocalBackend::Native, "Windows".to_owned())];
    choices.extend(distros.into_iter().map(|d| (LocalBackend::Wsl { distro: d.clone() }, format!("WSL · {d}"))));
    if let LocalBackend::Wsl { distro } = &current
        && !choices.iter().any(|(c, _)| c == &current)
    {
        choices.push((current.clone(), format!("WSL · {distro} (not installed)")));
    }
    h_flex()
        .gap_1()
        .flex_wrap()
        .children(choices.into_iter().enumerate().map(|(ix, (choice, label))| {
            let selected = choice == current;
            let app = app.clone();
            Button::new(("local-backend", ix))
                .small()
                .when(selected, |b| b.primary())
                .when(!selected, |b| b.outline())
                .label(label)
                .on_click(move |_, _, cx| app.update(cx, |app, cx| app.set_local_backend(choice.clone(), cx)))
        }))
        .into_any_element()
}

fn hosts_list(app: &Entity<AppState>, _: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let state = app.read(cx);
    let active = state.active_entry().id.clone();
    let rows: Vec<_> = state
        .hosts()
        .hosts
        .iter()
        .map(|entry| {
            let summary = state.summary(&entry.id);
            let ephemeral = state.is_ephemeral(&entry.id);
            (entry.clone(), summary, ephemeral)
        })
        .collect();
    v_flex()
        .w_full()
        .gap_1()
        .children(rows.into_iter().map(|(entry, summary, ephemeral)| {
            let (tone, status) = status_line(&entry, &summary);
            let shown = entry.id == active;
            let label = entry.label();
            // The address, unless the name already is it.
            let address = match &entry.kind {
                HostKind::Local => String::new(),
                HostKind::Ssh { target, port, identity } => {
                    let mut text = format!("{target}{}", port.map(|p| format!(":{p}")).unwrap_or_default());
                    if !identity.is_empty() {
                        text.push_str(&format!(" · {identity}"));
                    }
                    text
                }
                HostKind::Wsl { distro } => distro.clone(),
                HostKind::Url { url, .. } => {
                    let routes = orbit_net::routes::candidates(&entry);
                    let plain = |r: &String| orbit_net::noise::split_key(r).0.to_owned();
                    if entry.routes.is_empty() { plain(url) } else { routes.iter().map(plain).collect::<Vec<_>>().join(" → ") }
                }
            };
            let detail = if address.is_empty() || address == label { entry.kind_label().to_owned() } else { format!("{} · {address}", entry.kind_label()) };
            let version = match &summary.phase {
                Some(LinkPhase::Ready(info)) => Some(format!("orbitd {}", info.version)),
                _ => None,
            };
            let id = SharedString::from(entry.id.clone());
            let (switch_id, rename_id, remove_id, routes_id) = (id.clone(), entry.id.clone(), entry.id.clone(), entry.id.clone());
            let (rename_app, remove_app, routes_app) = (app.clone(), app.clone(), app.clone());
            let direct = matches!(entry.kind, HostKind::Url { .. }) && !ephemeral;
            let name = label;
            let removable = !entry.is_local() && !ephemeral;
            h_flex()
                .w_full()
                .gap_3()
                .py_1()
                .text_sm()
                .child(Icon::new(kind_icon(&entry)).small().text_color(theme.muted_foreground))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name.clone()))
                                .when(shown, |el| el.child(div().text_xs().text_color(theme.muted_foreground).child("Shown"))),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(dot(tone, cx))
                                .child(div().min_w_0().truncate().child(format!("{status} · {detail}")))
                                .when_some(version, |el, v| el.child(div().flex_none().child(format!("· {v}")))),
                        ),
                )
                .when(!shown, |el| {
                    el.child(Button::new(SharedString::from(format!("host-show-{id}"))).outline().small().label("Show").on_click(
                        move |_, window, cx| {
                            super::switch_to(switch_id.clone(), window, cx);
                        },
                    ))
                })
                .when(direct, |el| {
                    el.child(
                        Button::new(SharedString::from(format!("host-routes-{id}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::Route))
                            .tooltip("Routes")
                            .on_click(move |_, window, cx| edit_routes(&routes_app, &routes_id, window, cx)),
                    )
                })
                .when(!ephemeral, |el| {
                    el.child(
                        Button::new(SharedString::from(format!("host-rename-{id}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::Pencil))
                            .tooltip("Rename")
                            .on_click(move |_, window, cx| rename(&rename_app, &rename_id, window, cx)),
                    )
                })
                .when(removable, |el| {
                    el.child(
                        Button::new(SharedString::from(format!("host-remove-{id}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::Trash))
                            .tooltip(if shown { "Show another host to remove this one" } else { "Remove" })
                            .disabled(shown)
                            .on_click(move |_, window, cx| remove(&remove_app, &remove_id, window, cx)),
                    )
                })
        }))
        .child(
            h_flex().pt_2().child(
                Button::new("hosts-add")
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::Plus))
                    .label("Add host…")
                    .on_click(|_, window, cx| super::add::open(window, cx)),
            ),
        )
        .into_any_element()
}

fn rename(app: &Entity<AppState>, id: &str, window: &mut Window, cx: &mut App) {
    let Some(entry) = app.read(cx).hosts().get(id).cloned() else { return };
    let input = cx.new(|cx| InputState::new(window, cx).placeholder(entry.label()).default_value(entry.name.clone()));
    input.update(cx, |i, cx| i.focus(window, cx));
    let (app, id) = (app.clone(), id.to_owned());
    window.open_dialog(cx, move |dialog, _, _| {
        let (app, id, input) = (app.clone(), id.clone(), input.clone());
        dialog
            .title("Rename host")
            .w(px(420.))
            .child(v_flex().gap_2().child(Input::new(&input)).child(div().text_xs().child("Leave empty for its address.")))
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("rename-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("rename-ok").primary().label("Rename"))),
            )
            .on_ok(move |_, _, cx| {
                let name = input.read(cx).value().to_string();
                app.update(cx, |app, cx| app.rename_host(&id, &name, cx));
                true
            })
    });
}

fn balance_list(app: &Entity<AppState>, cx: &mut App) -> AnyElement {
    use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
    use orbit_net::balance::Weight;
    let hosts = app.read(cx).hosts().hosts.clone();
    v_flex()
        .w_full()
        .gap_1()
        .children(hosts.into_iter().map(|entry| {
            let weight = Weight::from_key(&entry.balance);
            let (app, id) = (app.clone(), entry.id.clone());
            h_flex()
                .w_full()
                .gap_3()
                .text_sm()
                .child(Icon::new(kind_icon(&entry)).small().text_color(cx.theme().muted_foreground))
                .child(div().flex_1().min_w_0().truncate().child(entry.label()))
                .child(
                    Button::new(SharedString::from(format!("host-balance-{}", entry.id)))
                        .outline()
                        .small()
                        .label(weight.label())
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, _, _| {
                            for w in Weight::ALL {
                                let (app, id) = (app.clone(), id.clone());
                                menu = menu.item(PopupMenuItem::new(w.label()).checked(w == weight).on_click(move |_, _, cx| {
                                    app.update(cx, |app, cx| app.set_balance(&id, w, cx));
                                }));
                            }
                            menu
                        }),
                )
        }))
        .into_any_element()
}

/// A direct host's ways to be reached, one per line, best first.
fn edit_routes(app: &Entity<AppState>, id: &str, window: &mut Window, cx: &mut App) {
    let Some(entry) = app.read(cx).hosts().get(id).cloned() else { return };
    let text = orbit_net::routes::candidates(&entry).iter().map(|r| orbit_net::noise::split_key(r).0.to_owned()).collect::<Vec<_>>().join("\n");
    let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 8).placeholder("ws://192.168.1.20:7840/\nws://100.101.102.103:7840/\nssh:me@studio").default_value(text));
    input.update(cx, |i, cx| i.focus(window, cx));
    let error = cx.new(|_| None::<String>);
    let (app, id) = (app.clone(), id.to_owned());
    window.open_dialog(cx, move |dialog, _, cx| {
        let (app, id, input, error) = (app.clone(), id.clone(), input.clone(), error.clone());
        let shown = error.read(cx).clone();
        let theme = cx.theme().clone();
        dialog
            .title(format!("Routes to “{}”", entry.label()))
            .w(px(480.))
            .child(
                v_flex()
                    .gap_2()
                    .child(div().font_family(theme.mono_font_family.clone()).child(Textarea::new(&input)))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        "One per line, best first: ws://address:port/ (its local network, Tailscale or VPN address) or \
                         ssh:user@host. Orbit uses the first that answers and moves when the network changes. Every \
                         address keeps this computer’s key.",
                    ))
                    .when_some(shown, |el, message| el.child(div().text_xs().text_color(theme.danger).child(message))),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("routes-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("routes-save").primary().label("Save"))),
            )
            .on_ok(move |_, _, cx| match orbit_net::routes::parse(&input.read(cx).value()) {
                Ok(routes) => {
                    app.update(cx, |app, cx| app.set_routes(&id, routes, cx));
                    true
                }
                Err(message) => {
                    error.update(cx, |e, cx| {
                        *e = Some(message);
                        cx.notify();
                    });
                    false
                }
            })
    });
}

fn remove(app: &Entity<AppState>, id: &str, window: &mut Window, cx: &mut App) {
    let Some(entry) = app.read(cx).hosts().get(id).cloned() else { return };
    let (app, id) = (app.clone(), id.to_owned());
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (app, id) = (app.clone(), id.clone());
        alert
            .title(format!("Remove “{}”?", entry.label()))
            .description(
                "This window stops showing its threads. Nothing on that computer changes: its agents, threads and \
                 orbitd stay, and you can add it again.",
            )
            .confirm()
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                app.update(cx, |app, cx| app.remove_host(&id, cx));
                true
            })
    });
}
