//! What waits for the connection, and what the app keeps on the phone.
//!
//! * The strip under the connection's state: "2 changes waiting to send"
//!   (or "Sending 2 changes…"), which opens the list of them; each can be
//!   dropped there. Thread rows with a change waiting say so.
//! * Diagnostics (More › Diagnostics): the crash reports this phone kept,
//!   and Copy diagnostics, the only way they leave it.

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::{OutboxUpdate, QueuedChange};

use crate::store::{Route, Store};
use crate::ui::{Tone, button, caption, card, section_title, text_button};

/// The strip's words, or `None` when nothing waits.
pub fn waiting_label(outbox: &OutboxUpdate) -> Option<String> {
    let n = outbox.items.len();
    let changes = if n == 1 { "1 change".to_owned() } else { format!("{n} changes") };
    match (n, outbox.sending) {
        (0, _) => None,
        (_, true) => Some(format!("Sending {changes}…")),
        (_, false) => Some(format!("{changes} waiting to send")),
    }
}

/// Whether `thread` has a change waiting.
pub fn thread_waits(outbox: &OutboxUpdate, thread: u64) -> bool {
    outbox.threads.contains(&thread)
}

/// The strip under the page title while changes wait; it opens the list.
pub fn outbox_strip() -> impl IntoElement {
    let store = Store::get();
    when(move || store.outbox.with(|o| !o.items.is_empty()), move || {
        let label = move || store.outbox.with(waiting_label).unwrap_or_default();
        view()
            .test_id("outbox-strip")
            .role(AccessibilityRole::Button)
            .label(label)
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .bg(move || theme().secondary)
            .active(|s| s.opacity(0.7))
            .on_press(move || store.push(Route::Outbox))
            .child(view().w(px(8.0)).h(px(8.0)).rounded_full().bg(move || theme().primary))
            .child(text(label).flex_1().text_size(px(14.0)).text_color(move || theme().secondary_foreground))
            .child(text("Show").text_size(px(14.0)).font_weight(FontWeight::MEDIUM).text_color(move || theme().primary))
    })
}

/// The changes waiting to be sent, oldest first, each with "Don't send".
pub fn outbox_view() -> impl IntoElement {
    let store = Store::get();
    scroll().flex_1().child(
        view()
            .pb_6()
            .child(
                caption(move || {
                    if store.outbox.with(|o| o.sending) {
                        "Sending them now, in order.".to_owned()
                    } else {
                        "These go to the computer, in order, as soon as it can be reached.".to_owned()
                    }
                })
                .px_4()
                .pt_3(),
            )
            .child(when(move || store.outbox.with(|o| o.items.is_empty()), || caption("Nothing is waiting.").px_4().pt_3()))
            .child(each(move || store.outbox.with(|o| o.items.clone()), |c: &QueuedChange| c.id, |change, _| change_row(change.get_untracked()))),
    )
}

fn change_row(change: QueuedChange) -> impl IntoElement {
    let store = Store::get();
    let thread_title = change
        .thread
        .and_then(|id| store.threads.with_untracked(|rows| rows.iter().find(|r| r.id == id).map(|r| r.title.clone())));
    let detail = match thread_title {
        Some(title) => format!("“{title}” · {}", ago(change.queued_ms)),
        None => ago(change.queued_ms),
    };
    let id = change.id;
    view()
        .test_id("queued-change")
        .flex_row()
        .items_center()
        .gap_3()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(move || theme().border)
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(text(change.label.clone()).text_size(px(16.0)).text_color(move || theme().foreground))
                .child(caption(SharedString::from(detail))),
        )
        .child(text_button("Don’t send", move || {
            if let Some(core) = store.core() {
                core.discard_queued(id);
            }
        }).label(format!("Don’t send {}", change.label)))
}

/// "just now", "5 min ago", "2 h ago", "3 d ago".
pub fn ago_from(then_ms: u64, now_ms: u64) -> String {
    let minutes = now_ms.saturating_sub(then_ms) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

fn ago(then_ms: u64) -> String {
    ago_from(then_ms, nsh_core::time::unix_ms() as u64)
}

/// More › Diagnostics: the crash reports kept on this phone, and Copy
/// diagnostics. Nothing is sent anywhere by the app.
pub fn diagnostics_view() -> impl IntoElement {
    let store = Store::get();
    let folder = crate::store::data_folder();
    let reports = signal(orbit_mobile::crash_reports(&folder));
    let copied = signal(false);
    let reload = {
        let folder = folder.clone();
        move || reports.set(orbit_mobile::crash_reports(&folder))
    };
    scroll().flex_1().child(
        view()
            .pb_6()
            .gap_2()
            .child(
                card()
                    .mx_4()
                    .mt_3()
                    .child(caption(
                        "Orbit sends nothing about you or this phone anywhere. To report a problem, copy the diagnostics and paste them where you choose. They name your computers and how they’re reached, never their addresses, keys or tokens.",
                    ))
                    .child(button(
                        move || if copied.get() { "Copied".to_owned() } else { "Copy diagnostics".to_owned() },
                        Tone::Primary,
                        || true,
                        move || {
                            let Some(core) = store.core() else { return };
                            let text = core.diagnostics(&crate::store::data_folder(), &crate::lifecycle::app_facts());
                            spawn(async move {
                                let _ = set_clipboard(text).await;
                                copied.set(true);
                                announce_for_accessibility("Diagnostics copied");
                            });
                        },
                    )),
            )
            .child(section_title("Crash reports"))
            .child(when(move || reports.with(Vec::is_empty), || caption("No crashes. Good.").px_4()))
            .child(each(
                move || reports.get(),
                |r: &orbit_mobile::CrashReport| r.id.clone(),
                |report, _| {
                    let report = report.get_untracked();
                    view()
                        .test_id("crash-report")
                        .px_4()
                        .py_2()
                        .gap(px(2.0))
                        .border_b_1()
                        .border_color(move || theme().border)
                        .child(text(report.headline()).number_of_lines(2).text_size(px(15.0)).text_color(move || theme().foreground))
                        .child(caption(format!("{} · {} · {}", ago(report.at_ms), report.app.version, report.thread)))
                },
            ))
            .child(when(move || reports.with(|r| !r.is_empty()), move || {
                let folder = folder.clone();
                let reload = reload.clone();
                view().px_4().pt_2().child(button("Delete crash reports", Tone::Destructive, || true, move || {
                    orbit_mobile::delete_crash_reports(&folder, None);
                    reload();
                }))
            })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(id: u64, thread: Option<u64>) -> QueuedChange {
        QueuedChange { id, label: "Pin the thread".into(), thread, queued_ms: 0 }
    }

    #[test]
    fn the_strip_counts_what_waits_and_says_when_it_goes() {
        let mut outbox = OutboxUpdate::default();
        assert_eq!(waiting_label(&outbox), None);
        outbox.items = vec![change(1, Some(4))];
        assert_eq!(waiting_label(&outbox).as_deref(), Some("1 change waiting to send"));
        outbox.items.push(change(2, None));
        outbox.sending = true;
        assert_eq!(waiting_label(&outbox).as_deref(), Some("Sending 2 changes…"));
        outbox.threads = vec![4];
        assert!(thread_waits(&outbox, 4));
        assert!(!thread_waits(&outbox, 5));
    }

    #[test]
    fn ages_read_short() {
        assert_eq!(ago_from(0, 30_000), "just now");
        assert_eq!(ago_from(0, 5 * 60_000), "5 min ago");
        assert_eq!(ago_from(0, 3 * 3_600_000), "3 h ago");
        assert_eq!(ago_from(0, 50 * 3_600_000), "2 d ago");
    }
}
