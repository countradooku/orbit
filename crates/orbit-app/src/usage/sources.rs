//! Settings › Usage › Limit sources: hubs that report other accounts'
//! limits (an HTTP quota endpoint, or a CLIProxyAPI hub), shown on the
//! limits popover and the Usage page beside this computer's own accounts.
//!
//! The settings carry each source's address; its token or management key
//! goes to the engine's keychain ([`UsageCommand::SetSourceKey`]) and never
//! comes back.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::{UsageModel, settings, update_settings};

/// A new source's id: `kind-N`, unused so far.
pub fn new_id(kind: LimitSourceKind, existing: &[LimitSource]) -> String {
    let prefix = match kind {
        LimitSourceKind::Http => "http",
        LimitSourceKind::Cliproxy => "cliproxy",
    };
    (1..).map(|n| format!("{prefix}-{n}")).find(|id| !existing.iter().any(|s| &s.id == id)).unwrap_or_default()
}

/// `https://` anywhere, `http://` only to this computer (the engine's HTTP
/// client refuses anything else).
pub fn check_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Enter the source’s address.".into());
    }
    orbit_core::telemetry::check_url(url)
}

/// What the board says about a source: `2 accounts`, or why it can't be
/// read.
pub fn status_line(source: &LimitSource, board: &QuotaBoard) -> String {
    let prefix = format!("{}:", source.id);
    let accounts = board.accounts.iter().filter(|a| a.instance.starts_with(&prefix)).count();
    if accounts > 0 {
        return if accounts == 1 { "1 account".into() } else { format!("{accounts} accounts") };
    }
    match board.account(&source.id).map(|a| &a.status) {
        _ if !source.enabled => "Off".into(),
        Some(QuotaStatus::Unavailable(m) | QuotaStatus::NoPlan(m)) => m.clone(),
        Some(QuotaStatus::Loading) => "Reading…".into(),
        _ => "Read while Orbit is in front".into(),
    }
}

fn send_key(source: String, key: Option<String>, window: &mut Window, cx: &mut App) {
    let app = cx.global::<UsageModel>().app.clone();
    let task = app.update(cx, |app, cx| app.call(Command::Usage(UsageCommand::SetSourceKey { source, key }), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        if let Err(message) = task.await {
            let _ = handle.update(cx, |_, window, cx| {
                use gpui_kit::component::WindowExt as _;
                window.push_notification(crate::notify::error(message).title("Couldn’t store the key"), cx)
            });
        }
    })
    .detach();
}

/// The list, each source with its status, on/off, Key… and Remove; then
/// Add source.
pub fn list(cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let board = cx.global::<UsageModel>().app.read(cx).state().quota.clone();
    let sources = settings(cx).sources;
    v_flex()
        .w_full()
        .gap_2()
        .children(sources.into_iter().map(|source| {
            let id = source.id.clone();
            let (toggle_id, key_id, remove_id) = (id.clone(), id.clone(), id.clone());
            let key_label = if source.has_key { "Change key…" } else { "Set key…" };
            h_flex()
                .w_full()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(source.display_name()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(format!("{} · {} · {}", source.kind.label(), source.url, status_line(&source, &board))),
                        ),
                )
                .child(Switch::new(SharedString::from(format!("source-on-{id}"))).small().accessibility_label(source.display_name()).checked(source.enabled).on_click(
                    move |on, _, cx| {
                        let (id, on) = (toggle_id.clone(), *on);
                        update_settings(cx, |s| {
                            if let Some(source) = s.sources.iter_mut().find(|x| x.id == id) {
                                source.enabled = on;
                            }
                        });
                    },
                ))
                .child(
                    Button::new(SharedString::from(format!("source-key-{id}")))
                        .ghost()
                        .small()
                        .label(key_label)
                        .on_click(move |_, window, cx| open_key(key_id.clone(), window, cx)),
                )
                .child(Button::new(SharedString::from(format!("source-remove-{id}"))).ghost().small().label("Remove").on_click(
                    move |_, window, cx| {
                        let id = remove_id.clone();
                        send_key(id.clone(), None, window, cx);
                        update_settings(cx, |s| s.sources.retain(|x| x.id != id));
                    },
                ))
        }))
        .child(h_flex().gap_2().children(LimitSourceKind::ALL.map(|kind| {
            Button::new(SharedString::from(format!("source-add-{kind:?}")))
                .outline()
                .small()
                .icon(IconName::Plus)
                .label(format!("Add {}…", kind.label()))
                .on_click(move |_, window, cx| open_add(kind, window, cx))
        })))
        .into_any_element()
}

/// Asks for a source's key.
fn open_key(source: String, window: &mut Window, cx: &mut App) {
    let key = cx.new(|cx| InputState::new(window, cx).placeholder("Token or management key").masked(true));
    let focus = key.clone();
    window.defer(cx, move |window, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (key, source) = (key.clone(), source.clone());
        dialog
            .title("Limit source key")
            .w(px(440.))
            .child(
                v_flex().gap_3().child(Input::new(&key).mask_toggle()).child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Kept in the system keychain on the computer that reads the source; never in settings or logs. Empty removes it."),
                ),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("save-key").primary().label("Save key"))),
            )
            .on_ok(move |_, window, cx| {
                let value = key.read(cx).value().trim().to_owned();
                send_key(source.clone(), (!value.is_empty()).then_some(value), window, cx);
                true
            })
    });
}

/// Adds a source: its name, address and key.
fn open_add(kind: LimitSourceKind, window: &mut Window, cx: &mut App) {
    let placeholder = match kind {
        LimitSourceKind::Http => "https://quota.example.com/v1/limits",
        LimitSourceKind::Cliproxy => "https://hub.example.com/management.html",
    };
    let label = cx.new(|cx| InputState::new(window, cx).placeholder("Optional"));
    let url = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    let key = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(if kind == LimitSourceKind::Cliproxy { "Management key" } else { "Optional bearer token" })
            .masked(true)
    });
    let error: Entity<Option<String>> = cx.new(|_| None);
    let focus = url.clone();
    window.defer(cx, move |window, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let field = |text: &'static str, state: &Entity<InputState>| {
            v_flex().gap_1p5().child(div().text_sm().font_weight(FontWeight::MEDIUM).child(text)).child(Input::new(state))
        };
        let (label_s, url_s, key_s, error_s) = (label.clone(), url.clone(), key.clone(), error.clone());
        let about = match kind {
            LimitSourceKind::Http => {
                "Orbit asks it for {\"version\": 1, \"accounts\": [...]} with each account’s windows (id, label, usedPercent, resetsAt)."
            }
            LimitSourceKind::Cliproxy => {
                "Orbit lists the hub’s Claude and Codex sign-ins through its management API and reads each one’s limits through the hub."
            }
        };
        dialog
            .title(format!("Add {}", kind.label()))
            .w(px(480.))
            .child(
                v_flex()
                    .gap_3()
                    .child(field("Address", &url))
                    .child(field("Name", &label))
                    .child(field("Key", &key))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(about))
                    .children(error.read(cx).clone().map(|e| div().text_sm().text_color(theme.danger).child(e))),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("add-source").primary().label("Add source"))),
            )
            .on_ok(move |_, window, cx| {
                let address = url_s.read(cx).value().trim().to_owned();
                if let Err(message) = check_url(&address) {
                    error_s.update(cx, |e, cx| {
                        *e = Some(message);
                        cx.notify();
                    });
                    return false;
                }
                let secret = key_s.read(cx).value().trim().to_owned();
                if kind == LimitSourceKind::Cliproxy && secret.is_empty() {
                    error_s.update(cx, |e, cx| {
                        *e = Some("A CLIProxyAPI hub needs its management key.".into());
                        cx.notify();
                    });
                    return false;
                }
                let mut next = settings(cx);
                let id = new_id(kind, &next.sources);
                next.sources.push(LimitSource {
                    id: id.clone(),
                    kind,
                    label: label_s.read(cx).value().trim().to_owned(),
                    url: address,
                    enabled: true,
                    has_key: false,
                });
                // Saved now, so the engine knows the source before its key.
                let saved = super::save_now(next, cx);
                let handle = window.window_handle();
                cx.spawn(async move |cx| {
                    if saved.await.is_ok() && !secret.is_empty() {
                        let _ = handle.update(cx, |_, window, cx| send_key(id, Some(secret), window, cx));
                    }
                })
                .detach();
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use super::{check_url, new_id, status_line};
    use orbit_proto::{AccountQuota, LimitSource, LimitSourceKind, QuotaBoard, QuotaStatus};

    #[test]
    fn new_sources_get_free_ids_and_checked_addresses() {
        let existing = vec![LimitSource { id: "http-1".into(), ..Default::default() }];
        assert_eq!(new_id(LimitSourceKind::Http, &existing), "http-2");
        assert_eq!(new_id(LimitSourceKind::Cliproxy, &existing), "cliproxy-1");
        assert!(check_url("").is_err());
        assert!(check_url("https://hub.example.com").is_ok());
        assert!(check_url("http://127.0.0.1:8317/management.html").is_ok());
        assert!(check_url("http://hub.lan:8317").is_err());
    }

    #[test]
    fn a_source_says_what_it_read() {
        let source = LimitSource { id: "hub".into(), url: "https://h".into(), enabled: true, ..Default::default() };
        let mut board = QuotaBoard::default();
        assert_eq!(status_line(&source, &board), "Read while Orbit is in front");
        board.accounts.push(AccountQuota { instance: "hub".into(), status: QuotaStatus::Unavailable("Bad key".into()), ..Default::default() });
        assert_eq!(status_line(&source, &board), "Bad key");
        board.accounts = vec![AccountQuota { instance: "hub:a".into(), ..Default::default() }, AccountQuota { instance: "hub:b".into(), ..Default::default() }];
        assert_eq!(status_line(&source, &board), "2 accounts");
    }
}
