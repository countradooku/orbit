//! Sharing a thread with a browser guest (the thread menu's "Share with a
//! guest…"), and Tailscale HTTPS serve (Settings › Hosts), which makes those
//! links reachable on the tailnet.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::dialog::DialogClose;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};

#[derive(Default)]
struct GuestModel {
    /// The link just made, shown once: its address.
    made: Option<String>,
    links: Vec<GuestLink>,
    view_only: bool,
    tailscale: Option<TailscaleStatus>,
    tailscale_busy: bool,
    error: Option<String>,
}

impl Global for GuestModel {}

fn model(cx: &mut App) -> &mut GuestModel {
    if !cx.has_global::<GuestModel>() {
        cx.set_global(GuestModel::default());
    }
    cx.global_mut::<GuestModel>()
}

fn call(app: &Entity<AppState>, command: HostCommand, cx: &mut App, done: impl FnOnce(Result<Reply, String>, &mut App) + 'static) {
    let task = app.update(cx, |app, cx| app.call(Command::Host(command), cx));
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            done(result, cx);
            cx.refresh_windows();
        });
    })
    .detach();
}

fn list(app: &Entity<AppState>, thread: ThreadId, cx: &mut App) {
    call(app, HostCommand::Guest(GuestCommand::List { thread: Some(thread) }), cx, |r, cx| {
        if let Ok(Reply::Host(HostReply::Guest(GuestReply::Links(links)))) = r {
            model(cx).links = links;
        }
    });
}

/// "Share with a guest…": make a link for `thread`, see the live ones,
/// revoke them.
pub fn share_dialog(app: Entity<AppState>, thread: &Thread, window: &mut Window, cx: &mut App) {
    let id = thread.id;
    let title = format!("Share “{}” with a guest", crate::thread::display_title(thread));
    {
        let m = model(cx);
        m.made = None;
        m.error = None;
        m.links.clear();
    }
    list(&app, id, cx);
    if model(cx).tailscale.is_none() {
        refresh_tailscale(&app, cx);
    }
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let now = now_ms();
        let m = model(cx);
        let (made, links, view_only, error) = (m.made.clone(), m.links.clone(), m.view_only, m.error.clone());
        let serving = m.tailscale.as_ref().is_some_and(|t| t.serving);
        let create_app = app.clone();
        let rows = links.into_iter().map(|l| {
            let (app, link_id) = (app.clone(), l.id.clone());
            let seen = if l.last_seen_ms == 0 { "not opened yet".to_owned() } else { format!("opened {}", crate::format::relative_time(l.last_seen_ms, now)) };
            h_flex()
                .gap_3()
                .py_1()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().child(format!("{} · {}", if l.label.is_empty() { "Guest" } else { &l.label }, if l.reply { "can write" } else { "view only" })))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{seen} · expires {}", crate::format::relative_time(l.expires_ms, now)))),
                )
                .child(Button::new(SharedString::from(format!("guest-revoke-{}", l.id))).small().ghost().label("Revoke").on_click(move |_, _, cx| {
                    let link_id = link_id.clone();
                    call(&app, HostCommand::Guest(GuestCommand::Revoke { id: link_id.clone() }), cx, move |r, cx| match r {
                        Ok(_) => model(cx).links.retain(|l| l.id != link_id),
                        Err(e) => model(cx).error = Some(e),
                    });
                }))
        });
        let made = made.map(|url| {
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(theme.muted_foreground).child("Send this address to the guest; it shows only now:"))
                .child(
                    h_flex()
                        .gap_1()
                        .child(div().flex_1().min_w_0().px_2().py_1().rounded(theme.radius).bg(theme.muted).text_xs().font_family(theme.mono_font_family.clone()).child(url.clone()))
                        .child(Clipboard::new("guest-url-copy").value(url)),
                )
        });
        dialog
            .title(title.clone())
            .w(px(520.))
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_sm().text_color(theme.muted_foreground).child(if serving {
                        "The guest opens the thread in a browser on your tailnet and follows it live; they see this thread only. Links work for a day."
                    } else {
                        "The guest opens the thread in a browser and follows it live; they see this thread only. Turn on Tailscale HTTPS in Settings › Hosts to reach guests on your tailnet; until then the link works on this computer."
                    }))
                    .child(
                        h_flex()
                            .gap_3()
                            .child(Checkbox::new("guest-view-only").label("View only").checked(view_only).on_click(|checked: &bool, _, cx| {
                                model(cx).view_only = *checked;
                                cx.refresh_windows();
                            }))
                            .child(div().flex_1())
                            .child(Button::new("guest-create").small().primary().label("Create link").on_click(move |_, _, cx| {
                                let reply = !model(cx).view_only;
                                let app = create_app.clone();
                                call(&app.clone(), HostCommand::Guest(GuestCommand::Create { thread: id, label: String::new(), reply, hours: 24 }), cx, move |r, cx| {
                                    match r {
                                        Ok(Reply::Host(HostReply::Guest(GuestReply::Created { link, url }))) => {
                                            let m = model(cx);
                                            m.made = Some(url);
                                            m.links.push(link);
                                            m.error = None;
                                        }
                                        Ok(_) => {}
                                        Err(e) => model(cx).error = Some(e),
                                    }
                                });
                            })),
                    )
                    .children(made)
                    .child(v_flex().gap_0p5().children(rows))
                    .children(error.map(|e| div().text_xs().text_color(theme.danger).child(e))),
            )
            .footer(h_flex().justify_end().child(DialogClose::new().child(Button::new("guest-done").outline().label("Done"))))
    });
    let _ = window;
}

fn refresh_tailscale(app: &Entity<AppState>, cx: &mut App) {
    model(cx).tailscale_busy = true;
    call(app, HostCommand::Tailscale(TailscaleCommand::Status), cx, |r, cx| {
        let m = model(cx);
        m.tailscale_busy = false;
        match r {
            Ok(Reply::Host(HostReply::Tailscale(t))) => m.tailscale = Some(t),
            Ok(_) => {}
            Err(e) => m.tailscale = Some(TailscaleStatus { error: e, ..Default::default() }),
        }
    });
}

fn tailscale_field(app: &Entity<AppState>, cx: &mut App) -> AnyElement {
    if model(cx).tailscale.is_none() && !model(cx).tailscale_busy {
        refresh_tailscale(app, cx);
    }
    let theme = cx.theme().clone();
    let m = model(cx);
    let status = m.tailscale.clone().unwrap_or_default();
    let busy = m.tailscale_busy;
    let line = if busy && m.tailscale.is_none() {
        "Checking…".to_owned()
    } else if !status.error.is_empty() {
        status.error.clone()
    } else if status.serving {
        format!("Serving on {}", status.url)
    } else {
        format!("Off. On, guest links and webhooks answer at https://{}", status.dns_name)
    };
    let app = app.clone();
    h_flex()
        .w_full()
        .gap_3()
        .child(div().flex_1().min_w_0().text_xs().text_color(if status.error.is_empty() { theme.muted_foreground } else { theme.danger }).child(line))
        .child(
            Switch::new("tailscale-serve")
                .checked(status.serving)
                .disabled(busy || !status.running)
                .on_click(move |on: &bool, _, cx| {
                    model(cx).tailscale_busy = true;
                    call(&app, HostCommand::Tailscale(TailscaleCommand::Serve { on: *on }), cx, |r, cx| {
                        let m = model(cx);
                        m.tailscale_busy = false;
                        match r {
                            Ok(Reply::Host(HostReply::Tailscale(t))) => m.tailscale = Some(t),
                            Ok(_) => {}
                            Err(e) => {
                                let mut t = m.tailscale.clone().unwrap_or_default();
                                t.error = e;
                                m.tailscale = Some(t);
                            }
                        }
                    });
                }),
        )
        .into_any_element()
}

pub fn tailscale_group(app: &Entity<AppState>) -> SettingGroup {
    let app = app.clone();
    SettingGroup::new().title("Tailscale HTTPS").item(
        SettingItem::new("Serve on your tailnet", SettingField::render(move |_, _, cx| tailscale_field(&app, cx)))
            .description(
                "`tailscale serve` puts this host's web listener (guest links, webhooks) on your tailnet over HTTPS, \
                 with a certificate for its .ts.net name. Paired devices don't need it: they connect encrypted already.",
            )
            .keywords(["tailscale", "https", "serve", "guest", "tailnet", "certificate"]),
    )
}
