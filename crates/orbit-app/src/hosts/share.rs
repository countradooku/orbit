//! Settings › Hosts › Share this computer: let other devices reach this
//! computer's background host over the network, paired with a short code
//! (see `orbit_net::share` and `docs/REMOTE.md` for the threat model).
//!
//! The host keeps the state; this page shows its [`ShareStatus`], read on
//! demand and every second while a code or a request is waiting.
//!
//! While a code is shown, so are a pairing link (`orbit://pair?host=…&code=…`)
//! and its QR code: pasted into Add host on the other device (or opened there
//! with Orbit installed), the link fills in the address and the code.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::clipboard::Clipboard;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

/// The host's sharing as last read.
#[derive(Default)]
struct Model {
    status: Option<Result<ShareStatus, String>>,
    reading: bool,
    poll: Option<Task<()>>,
}

impl Global for Model {}

fn status(cx: &App) -> Option<Result<ShareStatus, String>> {
    cx.try_global::<Model>().and_then(|m| m.status.clone())
}

/// Debug builds: `ORBIT_DEBUG_SHARE=1` shows a shared computer with a code
/// waiting, without listening on the network (for screenshots).
fn demo() -> Option<ShareStatus> {
    if !cfg!(debug_assertions) || std::env::var_os("ORBIT_DEBUG_SHARE").is_none() {
        return None;
    }
    Some(ShareStatus {
        enabled: true,
        listen: "100.101.102.103:7840".into(),
        addresses: vec![
            ShareAddress { ip: "100.101.102.103".into(), label: "Tailscale".into(), encrypted: true },
            ShareAddress { ip: "192.168.1.24".into(), label: "Local network".into(), encrypted: false },
        ],
        code: Some(PairingCode { code: "KTQW-8M3D".into(), expires_ms: now_ms() + 9 * 60_000 }),
        ..Default::default()
    })
}

/// Sends `command` to the shown host and keeps its answer.
fn send(command: ShareCommand, cx: &mut App) {
    if let Some(status) = demo() {
        cx.default_global::<Model>().status = Some(Ok(status));
        return;
    }
    let Some(app) = super::app_entity(cx) else { return };
    if !app.read(cx).active_entry().is_local() {
        return;
    }
    cx.default_global::<Model>().reading = true;
    let reply = app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Share(command)), cx));
    cx.spawn(async move |cx| {
        let result = reply.await;
        cx.update(|cx| {
            let model = cx.default_global::<Model>();
            model.reading = false;
            model.status = Some(match result {
                Ok(Reply::Host(HostReply::Share(status))) => Ok(*status),
                Ok(_) => Err("This host can’t share; update Orbit.".into()),
                Err(message) => Err(message),
            });
            keep_polling(cx);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Reads the status every second while a code or a request is waiting, or
/// Tailscale serve is starting or stopping.
fn keep_polling(cx: &mut App) {
    let waiting = matches!(status(cx), Some(Ok(s)) if s.code.is_some() || !s.pending.is_empty() || s.serve_busy);
    let model = cx.default_global::<Model>();
    if !waiting {
        model.poll = None;
        return;
    }
    if model.poll.is_some() {
        return;
    }
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(1)).await;
        cx.update(|cx| {
            cx.default_global::<Model>().poll = None;
            send(ShareCommand::Status, cx);
        });
    });
    cx.default_global::<Model>().poll = Some(task);
}

/// Reads the status once when the page first shows it.
fn ensure_read(cx: &mut App) {
    let model = cx.default_global::<Model>();
    if model.status.is_none() && !model.reading {
        send(ShareCommand::Status, cx);
    }
}

pub fn group(app: &Entity<AppState>, cx: &App) -> SettingGroup {
    let local = app.read(cx).active_entry().is_local();
    SettingGroup::new()
        .title("Share this computer")
        .description(if local {
            "Let Orbit on your other devices run agents here. Off until you turn it on; each device pairs with a code you \
             allow here, and you can remove it at any time. Connections are encrypted end to end, and devices check this \
             computer’s key."
        } else {
            "Shown for This computer. Switch to it to share it."
        })
        .items([
            SettingItem::new(
                "Share",
                SettingField::switch(
                    |cx| matches!(status(cx), Some(Ok(s)) if s.enabled),
                    |on, cx| {
                        let listen = match status(cx) {
                            Some(Ok(s)) if !s.listen.is_empty() => s.listen,
                            Some(Ok(s)) => default_listen(&s),
                            _ => format!("0.0.0.0:{}", orbit_net::DEFAULT_PORT),
                        };
                        send(if on { ShareCommand::Enable { listen } } else { ShareCommand::Disable }, cx);
                    },
                ),
            )
            .disabled(!local)
            .description("The background host listens for paired devices, and keeps running for them while this is on.")
            .keywords(["remote", "pair", "tailscale", "lan", "network", "listen"]),
            SettingItem::new("Address", SettingField::render(|options, _, cx| address(options.is_disabled(), cx)))
                .layout(Axis::Vertical)
                .disabled(!local),
            SettingItem::new("Pair a device", SettingField::render(|options, _, cx| pairing(options.is_disabled(), cx)))
                .layout(Axis::Vertical)
                .disabled(!local)
                .description("On the other device: Add host › Direct, with this computer’s address and the code. Both screens then show the same six digits; allow it here if they match."),
            SettingItem::new("Paired devices", SettingField::render(|options, _, cx| devices(options.is_disabled(), cx)))
                .layout(Axis::Vertical)
                .disabled(!local)
                .description("Removing a device closes its connection at once; it can pair again with a new code."),
        ])
}

/// Tailscale's address when there is one, else every network.
fn default_listen(status: &ShareStatus) -> String {
    let ip = status.addresses.iter().find(|a| a.encrypted).map(|a| a.ip.clone()).unwrap_or_else(|| "0.0.0.0".into());
    format!("{ip}:{}", orbit_net::DEFAULT_PORT)
}

/// A row's state in words ("No devices."), in the settings rows'
/// description style: it reads as part of the row, not as its title.
fn muted(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div().text_xs().text_color(cx.theme().muted_foreground).child(text.into()).into_any_element()
}

fn address(disabled: bool, cx: &mut App) -> AnyElement {
    if disabled {
        return muted("Not shared.", cx);
    }
    ensure_read(cx);
    let status = match status(cx) {
        None => return muted("Reading…", cx),
        Some(Err(message)) => return muted(message, cx),
        Some(Ok(status)) => status,
    };
    let theme = cx.theme().clone();
    let port = status.listen.rsplit_once(':').map(|(_, p)| p.to_owned()).unwrap_or_else(|| orbit_net::DEFAULT_PORT.to_string());
    let listening_ip = status.listen.rsplit_once(':').map(|(ip, _)| ip.to_owned()).unwrap_or_default();
    let mut choices: Vec<(String, String, bool)> =
        status.addresses.iter().map(|a| (a.ip.clone(), format!("{} · {}", a.label, a.ip), a.encrypted)).collect();
    choices.push(("0.0.0.0".into(), "Every network".into(), false));
    let shown: Vec<(String, String)> = status
        .addresses
        .iter()
        .filter(|a| listening_ip == "0.0.0.0" || a.ip == listening_ip)
        .map(|a| (format!("ws://{}:{port}/", a.ip), a.label.clone()))
        .collect();
    let encrypted = status.addresses.iter().any(|a| a.ip == listening_ip && a.encrypted);
    let on_tailnet = status.addresses.iter().any(|a| a.encrypted);
    let serving = !status.serve_url.is_empty();
    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex().gap_1().flex_wrap().children(choices.into_iter().map(|(ip, label, _)| {
                let selected = status.enabled && ip == listening_ip;
                let listen = format!("{ip}:{port}");
                Button::new(SharedString::from(format!("share-on-{ip}")))
                    .small()
                    .when(selected, |b| b.primary())
                    .when(!selected, |b| b.outline())
                    .label(label)
                    .on_click(move |_, _, cx| send(ShareCommand::Enable { listen: listen.clone() }, cx))
            })),
        )
        .when_some(status.error.clone(), |el, error| el.child(div().text_sm().text_color(theme.danger).child(error)))
        .when(status.enabled && status.error.is_none(), |el| {
            el.children(shown.into_iter().map(|(url, label)| {
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().font_family(theme.mono_font_family.clone()).child(url.clone()))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(label))
                    .child(Clipboard::new(SharedString::from(format!("share-url-{url}"))).value(url))
            }))
            .when(on_tailnet || serving, |el| {
                let (busy, error, url) = (status.serve_busy, status.serve_error.clone(), status.serve_url.clone());
                el.child(
                    v_flex()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("share-tailscale-serve")
                                        .small()
                                        .outline()
                                        .loading(busy)
                                        .label(if serving { "Stop the Tailscale HTTPS name" } else { "Give it a Tailscale HTTPS name" })
                                        .on_click(move |_, _, cx| send(ShareCommand::Serve { on: !serving }, cx)),
                                )
                                .when(!serving && !busy, |row| {
                                    row.child(div().text_xs().text_color(theme.muted_foreground).child(
                                        "Runs tailscale serve, so devices reach it at a stable wss:// name with Tailscale’s certificate.",
                                    ))
                                }),
                        )
                        .when(serving, |col| {
                            col.child(
                                h_flex()
                                    .gap_2()
                                    .text_sm()
                                    .child(div().font_family(theme.mono_font_family.clone()).child(url.clone()))
                                    .child(div().text_xs().text_color(theme.muted_foreground).child("Tailscale HTTPS · pairing links use it"))
                                    .child(Clipboard::new("share-url-serve").value(url)),
                            )
                        })
                        .when(!error.is_empty(), |col| col.child(div().text_xs().text_color(theme.danger).child(error))),
                )
            })
            .when_some(orbit_net::noise::parse_key(&status.key), |el, key| {
                let note = if encrypted {
                    "Encrypted twice: by Tailscale, and by Orbit (Noise) to this computer’s key"
                } else {
                    "Encrypted by Orbit (Noise) to this computer’s key"
                };
                el.child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{note}:"))
                        .child(div().font_family(theme.mono_font_family.clone()).child(orbit_net::noise::fingerprint(&key))),
                )
            })
        })
        .into_any_element()
}

fn pairing(disabled: bool, cx: &mut App) -> AnyElement {
    let status = match status(cx) {
        Some(Ok(status)) if status.enabled && !disabled => status,
        _ => return muted("Turn sharing on to pair a device.", cx),
    };
    let theme = cx.theme().clone();
    let now = now_ms();
    v_flex()
        .w_full()
        .gap_2()
        .child(match &status.code {
            Some(code) => {
                let left = code.expires_ms.saturating_sub(now).div_ceil(60_000);
                let link = pair_host(&status).map(|host| pair_link(&host, &code.code, &status.key));
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).font_family(theme.mono_font_family.clone()).child(code.code.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(format!("works for {left} min, for one device")))
                            .child(Button::new("share-new-code").ghost().small().label("New code").on_click(|_, _, cx| send(ShareCommand::NewCode, cx))),
                    )
                    .when_some(link, |el, link| {
                        el.child(
                            h_flex()
                                .gap_4()
                                .items_start()
                                .child(qr_code(&link))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Pairing link"))
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .child(div().min_w_0().truncate().text_xs().font_family(theme.mono_font_family.clone()).child(link.clone()))
                                                .child(Clipboard::new("share-pair-link").value(link)),
                                        )
                                        .child(div().text_xs().text_color(theme.muted_foreground).child(
                                            "Scan it or copy it to the other device, and paste it into Add host there: it fills in this address and the code.",
                                        )),
                                ),
                        )
                    })
                    .into_any_element()
            }
            None => Button::new("share-show-code")
                .outline()
                .small()
                .label("Show a pairing code")
                .on_click(|_, _, cx| send(ShareCommand::NewCode, cx))
                .into_any_element(),
        })
        .children(status.pending.iter().map(|request| {
            let (allow, deny) = (request.id, request.id);
            h_flex()
                .w_full()
                .gap_3()
                .p_2()
                .rounded(theme.radius)
                .bg(theme.muted)
                .text_sm()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(format!("{} asks to connect", request.device)))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(format!("from {}", request.from))),
                )
                .child(div().font_family(theme.mono_font_family.clone()).text_lg().child(request.verify.clone()))
                .child(
                    Button::new(SharedString::from(format!("share-allow-{}", request.id)))
                        .primary()
                        .small()
                        .label("Allow")
                        .tooltip("Only if the other device shows the same digits")
                        .on_click(move |_, _, cx| send(ShareCommand::Confirm { request: allow, accept: true }, cx)),
                )
                .child(
                    Button::new(SharedString::from(format!("share-deny-{}", request.id)))
                        .ghost()
                        .small()
                        .label("Deny")
                        .on_click(move |_, _, cx| send(ShareCommand::Confirm { request: deny, accept: false }, cx)),
                )
        }))
        .into_any_element()
}

fn devices(disabled: bool, cx: &mut App) -> AnyElement {
    let status = match status(cx) {
        Some(Ok(status)) if !disabled => status,
        _ => return muted("No devices.", cx),
    };
    if status.devices.is_empty() {
        return muted("No device is paired.", cx);
    }
    let theme = cx.theme().clone();
    let now = now_ms();
    v_flex()
        .w_full()
        .gap_1()
        .children(status.devices.iter().map(|device| {
            let seen = if device.connected {
                "connected now".to_owned()
            } else {
                match crate::format::relative_time(device.last_seen_ms, now) {
                    now if now == "now" => "seen just now".to_owned(),
                    rel => format!("seen {rel} ago"),
                }
            };
            let id = device.id.clone();
            let access_id = device.id.clone();
            h_flex()
                .w_full()
                .gap_3()
                .text_sm()
                .child(super::dot(if device.connected { super::Tone::Good } else { super::Tone::Idle }, cx))
                .child(div().flex_1().min_w_0().truncate().child(device.name.clone()))
                .child(div().text_color(theme.muted_foreground).child(seen))
                // Read only: it follows threads and settles, snoozes or wakes
                // them; anything else is refused here.
                .child(
                    div()
                        .id(SharedString::from(format!("share-read-only-tip-{}", device.id)))
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(
                                "It can follow threads and settle, snooze or wake them, but not send, change or delete anything.",
                            )
                            .build(window, cx)
                        })
                        .child(
                            Checkbox::new(SharedString::from(format!("share-read-only-{}", device.id)))
                                .checked(device.read_only)
                                .label("Read only")
                                .on_click(move |on: &bool, _, cx| {
                                    send(ShareCommand::SetReadOnly { device: access_id.clone(), read_only: *on }, cx)
                                }),
                        ),
                )
                .child(
                    Button::new(SharedString::from(format!("share-revoke-{}", device.id)))
                        .ghost()
                        .small()
                        .label("Remove")
                        .on_click(move |_, _, cx| send(ShareCommand::Revoke { device: id.clone() }, cx)),
                )
        }))
        .into_any_element()
}

// ── The pairing link ─────────────────────────────────────────────────────

/// The address a paired device should use (`orbit_net::share::pair_host`,
/// shared with `orbit pair`).
fn pair_host(status: &ShareStatus) -> Option<String> {
    orbit_net::share::pair_host(status)
}

/// `orbit://pair?host=<address>&code=<code>&key=<host key>`.
pub fn pair_link(host: &str, code: &str, key: &str) -> String {
    orbit_net::share::pair_link(host, code, key)
}

/// The address (with the host key pinned) and code a pairing link carries.
pub fn parse_pair_link(text: &str) -> Option<(String, String)> {
    orbit_net::share::parse_pair_link(text)
}

/// The link as a QR code: dark modules on white with a quiet zone, whatever
/// the theme, as scanners expect (the one place this page uses fixed
/// colors).
fn qr_code(link: &str) -> AnyElement {
    let Ok(code) = qrcode::QrCode::new(link.as_bytes()) else { return div().into_any_element() };
    let width = code.width();
    let dark: Vec<bool> = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
    const QUIET: usize = 3;
    let module = px(3.);
    let side = module * (width + 2 * QUIET) as f32;
    div()
        .flex_none()
        .size(side)
        .bg(gpui_kit::white())
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    for (ix, _) in dark.iter().enumerate().filter(|(_, d)| **d) {
                        let (x, y) = ((ix % width + QUIET) as f32, (ix / width + QUIET) as f32);
                        let origin = bounds.origin + point(module * x, module * y);
                        window.paint_quad(fill(Bounds { origin, size: size(module, module) }, gpui_kit::black()));
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use orbit_proto::{ShareAddress, ShareStatus};

    use super::{pair_host, pair_link, parse_pair_link};

    #[test]
    fn the_link_names_an_address_another_device_can_reach() {
        let address = |ip: &str, encrypted| ShareAddress { ip: ip.into(), label: String::new(), encrypted };
        let status = |listen: &str| ShareStatus {
            listen: listen.into(),
            addresses: vec![address("192.168.1.24", false), address("100.101.102.103", true)],
            ..Default::default()
        };
        assert_eq!(pair_host(&status("192.168.1.24:7840")).as_deref(), Some("ws://192.168.1.24:7840/"));
        // Every network: Tailscale's address first.
        assert_eq!(pair_host(&status("0.0.0.0:7840")).as_deref(), Some("ws://100.101.102.103:7840/"));
        assert_eq!(pair_host(&status("[::]:7840")).as_deref(), Some("ws://100.101.102.103:7840/"));
        assert_eq!(pair_host(&status("[fd7a:115c::1]:7840")).as_deref(), Some("ws://[fd7a:115c::1]:7840/"));
        assert_eq!(pair_host(&status("nonsense")), None);
    }

    #[test]
    fn pairing_links_carry_the_address_and_the_code() {
        let link = pair_link("ws://100.101.102.103:7840/", "ABCD-EFGH", "");
        assert!(link.starts_with("orbit://pair?host="), "{link}");
        assert_eq!(parse_pair_link(&link), Some(("ws://100.101.102.103:7840/".into(), "ABCD-EFGH".into())));
        let key = "ab".repeat(32);
        let pinned = pair_link("ws://100.101.102.103:7840/", "ABCD-EFGH", &key);
        assert_eq!(parse_pair_link(&pinned), Some((format!("ws://100.101.102.103:7840/#key={key}"), "ABCD-EFGH".into())));
        assert_eq!(parse_pair_link(&format!("  {link}\n")).map(|(_, code)| code), Some("ABCD-EFGH".into()));
        assert_eq!(parse_pair_link("ws://100.101.102.103:7840/"), None);
        assert_eq!(parse_pair_link("orbit://thread/thr_1"), None);
        assert_eq!(parse_pair_link("orbit://pair?host=ws://h:1/"), None);
    }
}
