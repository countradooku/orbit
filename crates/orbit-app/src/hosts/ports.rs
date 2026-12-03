//! Settings › Hosts › Ports: the shown host's localhost ports, forwarded to
//! this computer over the host's own connection (see `orbit_net::forward`
//! and `orbit_proto::tunnel`).
//!
//! The list is read from the host on demand (Refresh, and when the page
//! first shows it). Each port can be forwarded, opened in the system
//! browser once forwarded, or stopped. A thread's preview forwards the
//! ports it opens by itself; they show here too.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::ForwardInfo;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};

/// The ports last read, and from which host.
#[derive(Default)]
struct Model {
    host: String,
    ports: Option<Result<Vec<ListeningPort>, String>>,
    reading: bool,
    /// Why the last forward failed.
    error: Option<String>,
}

impl Global for Model {}

/// One row of the list: a port on the host, and its forward here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortRow {
    pub remote: u16,
    /// What listens there, as the host told.
    pub process: Option<String>,
    /// Reachable from the host's network too, not only its loopback.
    pub public: bool,
    /// Where it is served here, when forwarded.
    pub local: Option<u16>,
    pub connections: usize,
    /// The host no longer lists it (a forward to a stopped server).
    pub gone: bool,
}

/// The host's ports with their forwards, and forwards to ports the host no
/// longer lists, by port.
pub fn rows(ports: &[ListeningPort], forwards: &[ForwardInfo]) -> Vec<PortRow> {
    let mut rows: Vec<PortRow> = ports
        .iter()
        .map(|p| {
            let forward = forwards.iter().find(|f| f.remote == p.port);
            PortRow {
                remote: p.port,
                process: p.process.clone(),
                public: p.public,
                local: forward.map(|f| f.local),
                connections: forward.map_or(0, |f| f.connections),
                gone: false,
            }
        })
        .collect();
    for f in forwards {
        if !ports.iter().any(|p| p.port == f.remote) {
            rows.push(PortRow { remote: f.remote, process: None, public: false, local: Some(f.local), connections: f.connections, gone: true });
        }
    }
    rows.sort_by_key(|r| r.remote);
    rows
}

/// What a forwarded row says: `localhost:3000`, and how many connections.
pub fn forward_label(row: &PortRow) -> Option<String> {
    let local = row.local?;
    Some(match row.connections {
        0 => format!("localhost:{local}"),
        1 => format!("localhost:{local} · 1 connection"),
        n => format!("localhost:{local} · {n} connections"),
    })
}

fn app_entity(cx: &App) -> Option<Entity<AppState>> {
    super::app_entity(cx)
}

/// Reads the shown host's ports.
fn refresh(cx: &mut App) {
    let Some(app) = app_entity(cx) else { return };
    let host = app.read(cx).active_entry().id.clone();
    let model = cx.default_global::<Model>();
    model.reading = true;
    model.host = host.clone();
    let reply = app.update(cx, |app, cx| app.call(Command::Tunnel(TunnelCommand::Ports), cx));
    cx.spawn(async move |cx| {
        let result = reply.await;
        cx.update(|cx| {
            let model = cx.default_global::<Model>();
            if model.host != host {
                return;
            }
            model.reading = false;
            model.ports = Some(match result {
                Ok(Reply::Tunnel(TunnelReply::Ports(ports))) => Ok(ports),
                Ok(_) => Err("That host can’t list its ports; update Orbit there.".into()),
                Err(message) => Err(message),
            });
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Reads the ports once when the page first shows them for this host.
fn ensure_read(host: &str, cx: &mut App) {
    let model = cx.default_global::<Model>();
    if model.host != host {
        *model = Model::default();
    }
    if model.ports.is_none() && !model.reading {
        refresh(cx);
    }
}

fn forward(remote: u16, cx: &mut App) {
    let Some(forwards) = app_entity(cx).and_then(|app| app.read(cx).forwards().cloned()) else { return };
    let error = forwards.start(remote, None).err();
    cx.default_global::<Model>().error = error;
    cx.refresh_windows();
}

fn stop(remote: u16, cx: &mut App) {
    if let Some(forwards) = app_entity(cx).and_then(|app| app.read(cx).forwards().cloned()) {
        forwards.stop(remote);
    }
    cx.default_global::<Model>().error = None;
    cx.refresh_windows();
}

pub fn group(app: &Entity<AppState>, cx: &App) -> SettingGroup {
    let remote = app.read(cx).forwards().is_some();
    SettingGroup::new()
        .title("Ports")
        .description(if remote {
            "Servers listening on the shown host’s localhost, served on this computer’s localhost through Orbit’s \
             connection to it: no port opens on the host and no service relays it. A thread’s preview forwards the \
             addresses it opens by itself."
        } else {
            "Shown for another computer. Switch to it to reach its localhost ports from here."
        })
        .item(
            SettingItem::new("Forwarded ports", SettingField::render(|options, _, cx| list(options.is_disabled(), cx)))
                .layout(Axis::Vertical)
                .disabled(!remote)
                .keywords(["port", "forward", "tunnel", "localhost", "dev server", "preview"]),
        )
}

fn muted(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div().text_xs().text_color(cx.theme().muted_foreground).child(text.into()).into_any_element()
}

fn list(disabled: bool, cx: &mut App) -> AnyElement {
    if disabled {
        return muted("This computer’s ports need no forwarding.", cx);
    }
    let Some(app) = app_entity(cx) else { return muted("Not connected.", cx) };
    let host = app.read(cx).active_entry().id.clone();
    ensure_read(&host, cx);
    let forwards = app.read(cx).forwards().map(|f| f.list()).unwrap_or_default();
    let theme = cx.theme().clone();
    let model = cx.default_global::<Model>();
    let (ports, reading, error) = (model.ports.clone(), model.reading, model.error.clone());
    let header = h_flex()
        .w_full()
        .gap_2()
        .child(div().flex_1().text_xs().text_color(theme.muted_foreground).child(match &ports {
            None => "Reading…".to_owned(),
            Some(Err(message)) => message.clone(),
            Some(Ok(p)) if p.is_empty() && forwards.is_empty() => "Nothing listens on that host’s localhost.".to_owned(),
            Some(Ok(_)) => String::new(),
        }))
        .child(Button::new("ports-refresh").ghost().small().label(if reading { "Reading…" } else { "Refresh" }).on_click(|_, _, cx| refresh(cx)));
    let rows = rows(ports.and_then(Result::ok).as_deref().unwrap_or_default(), &forwards);
    v_flex()
        .w_full()
        .gap_1()
        .child(header)
        .when_some(error, |el, error| el.child(div().text_sm().text_color(theme.danger).child(error)))
        .children(rows.into_iter().map(|row| {
            let remote = row.remote;
            let label = forward_label(&row);
            let what = match (&row.process, row.gone) {
                (_, true) => "no longer listening".to_owned(),
                (Some(p), _) if row.public => format!("{p} · every address"),
                (Some(p), _) => p.clone(),
                (None, _) => String::new(),
            };
            h_flex()
                .w_full()
                .gap_3()
                .py_1()
                .text_sm()
                .child(div().w(px(64.)).font_family(theme.mono_font_family.clone()).child(format!(":{remote}")))
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(what))
                .map(|el| match (row.local, label) {
                    (Some(local), Some(label)) => {
                        let url = format!("http://localhost:{local}/");
                        el.child(div().font_family(theme.mono_font_family.clone()).text_xs().child(label))
                            .child(Clipboard::new(SharedString::from(format!("ports-copy-{remote}"))).value(url.clone()))
                            .child(
                                Button::new(SharedString::from(format!("ports-open-{remote}")))
                                    .ghost()
                                    .small()
                                    .label("Open")
                                    .on_click(move |_, _, cx| cx.open_url(&url)),
                            )
                            .child(
                                Button::new(SharedString::from(format!("ports-stop-{remote}")))
                                    .outline()
                                    .small()
                                    .label("Stop")
                                    .on_click(move |_, _, cx| stop(remote, cx)),
                            )
                    }
                    _ => el.child(
                        Button::new(SharedString::from(format!("ports-forward-{remote}")))
                            .outline()
                            .small()
                            .label("Forward")
                            .on_click(move |_, _, cx| forward(remote, cx)),
                    ),
                })
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{ForwardInfo, ListeningPort, forward_label, rows};

    fn port(port: u16, process: &str) -> ListeningPort {
        ListeningPort { port, process: Some(process.into()), pid: None, public: false }
    }

    #[test]
    fn rows_join_ports_and_forwards() {
        let ports = [port(5173, "node"), port(3000, "ruby")];
        let forwards = [ForwardInfo { remote: 5173, local: 5173, connections: 2 }, ForwardInfo { remote: 8080, local: 50001, connections: 0 }];
        let rows = rows(&ports, &forwards);
        assert_eq!(rows.iter().map(|r| (r.remote, r.local, r.gone)).collect::<Vec<_>>(), vec![
            (3000, None, false),
            (5173, Some(5173), false),
            (8080, Some(50001), true),
        ]);
        assert_eq!(forward_label(&rows[0]), None);
        assert_eq!(forward_label(&rows[1]).as_deref(), Some("localhost:5173 · 2 connections"));
        assert_eq!(forward_label(&rows[2]).as_deref(), Some("localhost:50001"));
    }
}
