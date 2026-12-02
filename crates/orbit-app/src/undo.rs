//! Undo notices: a short toast after a thread leaves the list (settled,
//! snoozed, archived, unpinned, its draft discarded) with an Undo button,
//! from the sidebar, the thread menu and the Inbox alike. `mod-z` outside a
//! text field undoes the latest one ([`crate::actions::UndoLast`]).
//!
//! The toasts time out after a few seconds of the window being in front:
//! GPUI Kit's own autohide keeps counting while the window is in the
//! background, so a notice raised just before the user switched away would
//! be gone when they come back. Undo notices keep their own clock, which
//! counts only while the window is in front.

use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::Sizable as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::thread::display_title;

/// How long a notice stays while the window is in front.
const SHOWN_FOR: Duration = Duration::from_secs(5);
/// How often the clock looks at the window.
const TICK: Duration = Duration::from_millis(200);

/// Marks Orbit's timed toasts, one per key.
struct TimedToast;

/// An undo waiting for its notice to time out.
struct Pending {
    key: u64,
    undo: Vec<Command>,
}

#[derive(Default)]
struct Undos {
    pending: Vec<Pending>,
    next: u64,
}

impl Global for Undos {}

/// What a notice says about `threads` after `verb` ("Settled", "Archived"):
/// the title for one, the count for several.
pub fn message(verb: &str, threads: &[&Thread]) -> String {
    match threads {
        [one] => format!("{verb} “{}”", display_title(one)),
        many => format!("{verb} {} threads", many.len()),
    }
}

/// The patch that puts back what `patch` changes on `thread`.
pub fn inverse(thread: &Thread, patch: &ThreadPatch) -> ThreadPatch {
    let mut undo = ThreadPatch::default();
    if patch.pinned.is_some() {
        undo.pinned = Some(thread.pinned);
    }
    if patch.archived.is_some() {
        undo.archived = Some(thread.archived);
    }
    if patch.unread.is_some() {
        undo.unread = Some(thread.unread);
    }
    if patch.settled.is_some() {
        undo.settled = Some(thread.settled_ms.is_some());
        // Settling unpins and wakes; undoing it puts both back.
        undo.pinned = Some(thread.pinned);
        undo.snooze_until = Some(thread.snoozed_until);
    }
    if patch.snooze_until.is_some() {
        undo.snooze_until = Some(thread.snoozed_until);
    }
    if patch.title.is_some() {
        undo.title = Some(thread.title.clone());
    }
    undo
}

/// Applies `patch` to every thread in `threads` and offers to undo it,
/// with the notice saying `verb` (and `detail` after the thread).
pub fn patch_with_undo(
    app: &Entity<AppState>,
    threads: &[Thread],
    patch: ThreadPatch,
    verb: &str,
    detail: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    if threads.is_empty() {
        return;
    }
    // Settings › General › Confirmations: archiving and unpinning can ask.
    if let Some(ask) = confirmation(&crate::settings::get(cx).general, threads, &patch) {
        let (app, threads, verb) = (app.clone(), threads.to_vec(), verb.to_owned());
        let refs: Vec<&Thread> = threads.iter().collect();
        let title = format!("{}?", message(ask.verb, &refs));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, threads, patch, verb, detail) = (app.clone(), threads.clone(), patch.clone(), verb.clone(), detail.clone());
            alert.title(title.clone()).description(ask.body).confirm().ok_text(ask.verb).on_ok(move |_, window, cx| {
                apply(&app, &threads, patch.clone(), &verb, detail.clone(), window, cx);
                true
            })
        });
        return;
    }
    apply(app, threads, patch, verb, detail, window, cx);
}

/// A question to ask before a patch, from the confirmation settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ask {
    /// The verb, for the title and the button ("Archive").
    pub verb: &'static str,
    pub body: &'static str,
}

/// Whether `patch` on `threads` asks first: it archives a thread that is
/// not archived with `confirm_archive` on, or unpins a pinned one with
/// `confirm_unpin` on.
pub fn confirmation(general: &GeneralSettings, threads: &[Thread], patch: &ThreadPatch) -> Option<Ask> {
    if general.confirm_archive && patch.archived == Some(true) && threads.iter().any(|t| !t.archived) {
        return Some(Ask { verb: "Archive", body: "Archived threads leave the list; they stay in the Archived shelf and can be brought back." });
    }
    if general.confirm_unpin && patch.pinned == Some(false) && threads.iter().any(|t| t.pinned) {
        return Some(Ask { verb: "Unpin", body: "Unpinned threads sort with the others again." });
    }
    None
}

fn apply(
    app: &Entity<AppState>,
    threads: &[Thread],
    patch: ThreadPatch,
    verb: &str,
    detail: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let undo: Vec<Command> =
        threads.iter().map(|t| Command::UpdateThread { id: t.id, patch: inverse(t, &patch) }).collect();
    for thread in threads {
        let patch = patch.clone();
        app.update(cx, |app, cx| app.run(Command::UpdateThread { id: thread.id, patch }, window, cx));
    }
    let refs: Vec<&Thread> = threads.iter().collect();
    let text = match detail {
        Some(detail) => format!("{} {detail}", message(verb, &refs)),
        None => message(verb, &refs),
    };
    offer(app, text, undo, window, cx);
}

/// Shows `text` with an Undo button that runs `undo`; the latest notice is
/// also what `mod-z` undoes.
pub fn offer(app: &Entity<AppState>, text: String, undo: Vec<Command>, window: &mut Window, cx: &mut App) {
    let undos = cx.default_global::<Undos>();
    undos.next += 1;
    let key = undos.next;
    undos.pending.push(Pending { key, undo });
    let app = app.clone();
    // Closed by hand, it can't be undone with mod-z either.
    let forget = move |_: &mut Window, cx: &mut App| {
        if let Some(undos) = cx.try_global::<Undos>()
            && undos.pending.iter().any(|p| p.key == key)
        {
            cx.global_mut::<Undos>().pending.retain(|p| p.key != key);
        }
    };
    let note = Notification::new().message(text).on_close(forget).action(move |_, _, cx| {
        let app = app.clone();
        Button::new(("undo", key)).small().label("Undo").on_click(cx.listener(move |note, _, window, cx| {
            run(&app, key, window, cx);
            note.dismiss(window, cx);
        }))
    });
    toast(note, key, window, cx);
}

/// Undoes the latest notice still showing; false when there is none.
pub fn undo_last(app: &Entity<AppState>, window: &mut Window, cx: &mut App) -> bool {
    let Some(key) = cx.try_global::<Undos>().and_then(|u| u.pending.last()).map(|p| p.key) else { return false };
    run(app, key, window, cx);
    window.remove_notification1::<TimedToast>(("timed", key), cx);
    true
}

fn run(app: &Entity<AppState>, key: u64, window: &mut Window, cx: &mut App) {
    let Some(undos) = cx.try_global::<Undos>() else { return };
    let Some(ix) = undos.pending.iter().position(|p| p.key == key) else { return };
    let pending = cx.global_mut::<Undos>().pending.remove(ix);
    for command in pending.undo {
        app.update(cx, |app, cx| app.run(command, window, cx));
    }
}

/// Pushes `note` and takes it down after [`SHOWN_FOR`] of the window being
/// active: the time the user could have seen it. `key` must be unique among
/// timed toasts.
fn toast(note: Notification, key: u64, window: &mut Window, cx: &mut App) {
    window.push_notification(note.id1::<TimedToast>(("timed", key)).autohide(false), cx);
    window
        .spawn(cx, async move |cx| {
            let mut shown = Duration::ZERO;
            while shown < SHOWN_FOR {
                cx.background_executor().timer(TICK).await;
                let Ok(active) = cx.update(|window, _| window.is_window_active()) else { return };
                if active {
                    shown += TICK;
                }
            }
            let _ = cx.update(|window, cx| {
                window.remove_notification1::<TimedToast>(("timed", key), cx);
                if let Some(undos) = cx.try_global::<Undos>()
                    && undos.pending.iter().any(|p| p.key == key)
                {
                    cx.global_mut::<Undos>().pending.retain(|p| p.key != key);
                }
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::{inverse, message};
    use orbit_proto::{Thread, ThreadPatch};

    #[test]
    fn archiving_and_unpinning_ask_only_when_set_to() {
        let mut general = orbit_proto::GeneralSettings::default();
        let pinned = Thread { pinned: true, ..Default::default() };
        let archive = ThreadPatch { archived: Some(true), ..Default::default() };
        let unpin = ThreadPatch { pinned: Some(false), ..Default::default() };
        assert_eq!(super::confirmation(&general, std::slice::from_ref(&pinned), &archive), None, "off by default");
        assert_eq!(super::confirmation(&general, std::slice::from_ref(&pinned), &unpin), None);
        general.confirm_archive = true;
        general.confirm_unpin = true;
        assert_eq!(super::confirmation(&general, std::slice::from_ref(&pinned), &archive).unwrap().verb, "Archive");
        assert_eq!(super::confirmation(&general, std::slice::from_ref(&pinned), &unpin).unwrap().verb, "Unpin");
        // Nothing to ask when nothing would change.
        let archived = Thread { archived: true, ..Default::default() };
        assert_eq!(super::confirmation(&general, std::slice::from_ref(&archived), &archive), None);
        assert_eq!(super::confirmation(&general, &[archived], &unpin), None);
    }

    #[test]
    fn undoing_a_settle_puts_back_the_pin_and_the_snooze() {
        let thread = Thread { pinned: true, snoozed_until: Some(9), ..Default::default() };
        let undo = inverse(&thread, &ThreadPatch { settled: Some(true), ..Default::default() });
        assert_eq!(undo.settled, Some(false));
        assert_eq!(undo.pinned, Some(true));
        assert_eq!(undo.snooze_until, Some(Some(9)));
        assert_eq!(undo.archived, None, "only what the patch touched");
    }

    #[test]
    fn undoing_a_snooze_wakes_or_restores_the_earlier_one() {
        let awake = Thread::default();
        let undo = inverse(&awake, &ThreadPatch { snooze_until: Some(Some(5)), ..Default::default() });
        assert_eq!(undo.snooze_until, Some(None));
        let unpinned = inverse(&Thread { pinned: true, ..Default::default() }, &ThreadPatch { pinned: Some(false), ..Default::default() });
        assert_eq!(unpinned.pinned, Some(true));
    }

    #[test]
    fn notices_name_one_thread_and_count_several() {
        let a = Thread { title: "Fix the login".into(), ..Default::default() };
        let b = Thread { title: "Other".into(), ..Default::default() };
        assert_eq!(message("Settled", &[&a]), "Settled “Fix the login”");
        assert_eq!(message("Archived", &[&a, &b]), "Archived 2 threads");
    }
}
