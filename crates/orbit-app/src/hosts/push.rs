//! Settings › Hosts › Notifications on your phone: "Publish agent
//! activity" to paired devices through a self-hosted push relay
//! (`orbit_net::push`, `docs/RELAY.md`).
//!
//! The host keeps the state; this page shows its [`PushStatus`], read when
//! the page first shows it and after each change.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};

#[derive(Default)]
struct Model {
    status: Option<Result<PushStatus, String>>,
    reading: bool,
}

impl Global for Model {}

fn status(cx: &App) -> Option<Result<PushStatus, String>> {
    cx.try_global::<Model>().and_then(|m| m.status.clone())
}

fn current(cx: &App) -> PushStatus {
    match status(cx) {
        Some(Ok(status)) => status,
        _ => PushStatus::default(),
    }
}

/// Sends `command` to the shown host and keeps its answer.
fn send(command: PushCommand, cx: &mut App) {
    let Some(app) = super::app_entity(cx) else { return };
    if !app.read(cx).active_entry().is_local() {
        return;
    }
    cx.default_global::<Model>().reading = true;
    let reply = app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Push(command)), cx));
    cx.spawn(async move |cx| {
        let result = reply.await;
        cx.update(|cx| {
            let model = cx.default_global::<Model>();
            model.reading = false;
            model.status = Some(match result {
                Ok(Reply::Host(HostReply::Push(status))) => Ok(status),
                Ok(_) => Err("This host can’t publish notifications; update Orbit.".into()),
                Err(message) => Err(message),
            });
            cx.refresh_windows();
        });
    })
    .detach();
}

fn ensure_read(cx: &mut App) {
    let model = cx.default_global::<Model>();
    if model.status.is_none() && !model.reading {
        send(PushCommand::Status, cx);
    }
}

/// Where a forge posts so the relay (Settings › Hosts › Notifications on
/// your phone) holds the webhook with `token`'s deliveries while this
/// computer is offline; `None` without a relay and its token.
pub fn relay_hook_url(token: &str, cx: &mut App) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    ensure_read(cx);
    let status = current(cx);
    (!status.relay_url.is_empty() && status.has_token).then(|| orbit_net::push::webhook_drop_url(&status.relay_url, token))
}

/// Saves the relay settings with one field changed.
fn configure(change: impl FnOnce(&mut PushConfig), cx: &mut App) {
    let now = current(cx);
    let mut config = PushConfig { enabled: now.enabled, relay_url: now.relay_url, relay_token: String::new() };
    change(&mut config);
    send(PushCommand::Configure(config), cx);
}

pub fn group(app: &Entity<AppState>, cx: &App) -> SettingGroup {
    let local = app.read(cx).active_entry().is_local();
    SettingGroup::new()
        .title("Notifications on your phone")
        .description(if local {
            "Paired phones get a notification when a turn finishes or fails and when an agent needs you, a Live Activity \
             while it works, and widget counts. Everything is encrypted for each phone: the relay you run sees only \
             sealed blobs. Off until you turn it on."
        } else {
            "Shown for This computer. Switch to it to publish its agents’ activity."
        })
        .items([
            SettingItem::new("Publish agent activity", SettingField::switch(|cx| current(cx).enabled, |on, cx| configure(|c| c.enabled = on, cx)))
                .disabled(!local)
                .keywords(["push", "notification", "relay", "mobile", "phone", "live activity", "widget", "unifiedpush", "apns", "fcm"]),
            SettingItem::new(
                "Relay",
                SettingField::text(
                    "https://relay.example.com",
                    false,
                    |cx| current(cx).relay_url.into(),
                    |url, cx| configure(|c| c.relay_url = url.trim().to_owned(), cx),
                ),
            )
            .disabled(!local)
            .description("Your orbit-relay, needed for iPhone (APNs) and Firebase. Android phones on UnifiedPush work without one."),
            SettingItem::new(
                "Relay token",
                SettingField::text(
                    "Paste the token from orbit-relay new-token",
                    true,
                    // The saved token never comes back from the host.
                    |_| SharedString::default(),
                    |token, cx| {
                        if !token.trim().is_empty() {
                            configure(|c| c.relay_token = token.trim().to_owned(), cx)
                        }
                    },
                ),
            )
            .disabled(!local)
            .description(if current_has_token(cx) { "A token is saved. Paste another to replace it." } else { "No token saved." }),
            SettingItem::new("Phones", SettingField::render(|options, _, cx| devices(options.is_disabled(), cx)))
                .layout(Axis::Vertical)
                .disabled(!local)
                .description("A paired phone appears here once it allows notifications for this computer."),
        ])
}

fn current_has_token(cx: &App) -> bool {
    current(cx).has_token
}

fn muted(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div().text_xs().text_color(cx.theme().muted_foreground).child(text.into()).into_any_element()
}

fn devices(disabled: bool, cx: &mut App) -> AnyElement {
    if disabled {
        return muted("Not published.", cx);
    }
    ensure_read(cx);
    let status = match status(cx) {
        None => return muted("Reading…", cx),
        Some(Err(message)) => return muted(message, cx),
        Some(Ok(status)) => status,
    };
    let theme = cx.theme().clone();
    let now = now_ms();
    v_flex()
        .w_full()
        .gap_1()
        .when(status.devices.is_empty(), |el| el.child(muted("No phone has registered yet.", cx)))
        .children(status.devices.iter().map(|device| {
            let detail = if !device.error.is_empty() {
                device.error.clone()
            } else if device.last_push_ms == 0 {
                format!("{} · nothing sent yet", device.service)
            } else {
                format!("{} · last sent {} ago", device.service, crate::format::relative_time(device.last_push_ms, now))
            };
            let id = device.id.clone();
            let failed = !device.error.is_empty();
            h_flex()
                .w_full()
                .gap_3()
                .text_sm()
                .child(super::dot(if failed { super::Tone::Bad } else { super::Tone::Good }, cx))
                .child(div().flex_1().min_w_0().truncate().child(device.name.clone()))
                .child(div().min_w_0().truncate().text_color(if failed { theme.danger } else { theme.muted_foreground }).child(detail))
                .child(
                    Button::new(SharedString::from(format!("push-forget-{}", device.id)))
                        .ghost()
                        .small()
                        .label("Stop")
                        .tooltip("Stop sending notifications to this phone")
                        .on_click(move |_, _, cx| send(PushCommand::Forget { device: id.clone() }, cx)),
                )
        }))
        .when_some(status.error.clone(), |el, error| el.child(div().text_xs().text_color(theme.danger).child(error)))
        .when(status.enabled && !status.devices.is_empty(), |el| {
            el.child(
                h_flex().pt_1().child(
                    Button::new("push-test").outline().small().label("Send a test notification").on_click(|_, _, cx| send(PushCommand::Test, cx)),
                ),
            )
        })
        .into_any_element()
}
