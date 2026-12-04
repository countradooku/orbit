//! Calm notifications: tell the user when an agent needs them, fails,
//! waits for a usage limit or finishes, and nothing more.
//!
//! * **Transitions only.** A thread notifies when it gets a request it did
//!   not have, fails, starts waiting for a usage limit, or finishes a turn;
//!   never on the first load, never twice for the same request.
//! * **Not for what you are looking at.** Threads on screen in a focused
//!   window (the open thread and every tile) are skipped.
//! * **Bursts coalesce.** Notes that arrive within [`QUIET`] of each other
//!   become one notification ("3 threads need you"), flushed at most
//!   [`MAX_WAIT`] after the first.
//! * **The window decides the channel.** In front: an in-app toast. In the
//!   background: a system notification, the taskbar or dock asks for
//!   attention, and (if the user allows it) one short system sound.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    div, rems,
};
use orbit_proto::*;

use crate::thread::display_title;
use crate::ui::{Attention, request_line};

/// A burst ends after this long without a new note.
pub const QUIET: Duration = Duration::from_millis(450);
/// A burst is shown no later than this after its first note.
pub const MAX_WAIT: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NoteKind {
    /// Most urgent first: the order also ranks a burst's headline.
    NeedsYou,
    Failed,
    /// Waiting for a usage limit to reset: not a failure, the turn goes on
    /// by itself after the reset.
    Quota,
    Finished,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub thread: ThreadId,
    pub kind: NoteKind,
    pub title: String,
    pub detail: String,
}

struct Seen {
    attention: Attention,
    requests: Vec<RequestId>,
}

/// Remembers what each thread last looked like, to report transitions.
#[derive(Default)]
pub struct Tracker {
    seen: HashMap<ThreadId, Seen>,
    primed: bool,
}

impl Tracker {
    /// Compares the threads with what was seen before and returns the notes
    /// the user asked for. `looking` names threads on screen in a focused
    /// window: they update the record but never notify.
    pub fn observe<'a>(
        &mut self,
        threads: impl Iterator<Item = &'a Thread>,
        prefs: &NotificationSettings,
        looking: impl Fn(ThreadId) -> bool,
    ) -> Vec<Note> {
        let first = !self.primed;
        self.primed = true;
        let mut notes = Vec::new();
        let mut live = HashSet::new();
        for thread in threads {
            live.insert(thread.id);
            let attention = Attention::of(thread);
            let requests: Vec<RequestId> = thread.pending.iter().map(|p| p.request.id).collect();
            let before = self.seen.insert(thread.id, Seen { attention, requests: requests.clone() });
            let Some(before) = before else {
                // A thread seen for the first time (just created, or the first
                // load) has nothing to transition from.
                continue;
            };
            if first || thread.archived || thread.snoozed_until.is_some() || looking(thread.id) {
                continue;
            }
            let title = display_title(thread).to_owned();
            let fresh = thread.pending.iter().find(|p| !before.requests.contains(&p.request.id));
            let note = match (fresh, attention) {
                (Some(pending), _) if prefs.requests => {
                    Some((NoteKind::NeedsYou, request_line(&pending.request.kind)))
                }
                // One setting covers both (Settings › Notifications).
                (None, Attention::Failed) if before.attention != attention && prefs.failed => {
                    let detail = match &thread.status {
                        ThreadStatus::Failed { message } => message.clone(),
                        _ => "The turn failed.".into(),
                    };
                    Some((NoteKind::Failed, detail))
                }
                (None, Attention::RateLimited) if before.attention != attention && prefs.failed => {
                    let resets_ms = match thread.status {
                        ThreadStatus::RateLimited { resets_ms } => resets_ms,
                        _ => 0,
                    };
                    let resets = crate::format::resets_at(resets_ms, now_ms());
                    Some((NoteKind::Quota, format!("Waiting for the usage limit. {resets}.")))
                }
                (None, Attention::Unread) if before.attention == Attention::Working && prefs.finished => {
                    Some((NoteKind::Finished, "Finished. The result is ready.".into()))
                }
                _ => None,
            };
            if let Some((kind, detail)) = note {
                notes.push(Note { thread: thread.id, kind, title, detail });
            }
        }
        self.seen.retain(|id, _| live.contains(id));
        notes
    }
}

/// What one notification for a burst says, and where clicking it goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub kind: NoteKind,
    pub title: String,
    pub body: String,
    /// The thread to open; `None` opens the Inbox.
    pub open: Option<ThreadId>,
    /// Every thread in the burst, so their toasts can be closed when one of
    /// them is opened.
    pub threads: Vec<ThreadId>,
}

/// Folds a burst into one notification. Several notes for one thread keep
/// the most urgent.
pub fn summarize(notes: &[Note]) -> Option<Summary> {
    let mut per_thread: Vec<&Note> = Vec::new();
    for note in notes {
        match per_thread.iter_mut().find(|n| n.thread == note.thread) {
            Some(existing) if note.kind < existing.kind => *existing = note,
            Some(_) => {}
            None => per_thread.push(note),
        }
    }
    per_thread.sort_by_key(|n| n.kind);
    let first = *per_thread.first()?;
    let threads: Vec<ThreadId> = per_thread.iter().map(|n| n.thread).collect();
    if per_thread.len() == 1 {
        return Some(Summary {
            kind: first.kind,
            title: first.title.clone(),
            body: first.detail.clone(),
            open: Some(first.thread),
            threads,
        });
    }
    let count = |kind: NoteKind| per_thread.iter().filter(|n| n.kind == kind).count();
    let (needs, failed, quota, finished) =
        (count(NoteKind::NeedsYou), count(NoteKind::Failed), count(NoteKind::Quota), count(NoteKind::Finished));
    let n = per_thread.len();
    let title = if needs == n {
        format!("{n} threads need you")
    } else if failed == n {
        format!("{n} turns failed")
    } else if quota == n {
        format!("{n} threads wait for the usage limit")
    } else if finished == n {
        format!("{n} threads finished")
    } else {
        let mut parts = Vec::new();
        if needs > 0 {
            parts.push(format!("{needs} need{} you", if needs == 1 { "s" } else { "" }));
        }
        if failed > 0 {
            parts.push(format!("{failed} failed"));
        }
        if quota > 0 {
            parts.push(format!("{quota} waiting for the usage limit"));
        }
        if finished > 0 {
            parts.push(format!("{finished} finished"));
        }
        parts.join(" · ")
    };
    let mut body: Vec<&str> = per_thread.iter().take(3).map(|n| n.title.as_str()).collect();
    let more = n.saturating_sub(3);
    let more_text = format!("and {more} more");
    if more > 0 {
        body.push(&more_text);
    }
    Some(Summary { kind: first.kind, title, body: body.join(", "), open: None, threads })
}

// ── Error toasts ─────────────────────────────────────────────────────────

/// A summary longer than this keeps only its first sentence in view.
const SUMMARY_MAX: usize = 180;

/// An error toast: what went wrong in a line or two, the rest of the
/// message (a command's output, a stack of causes) behind "Details", and
/// Copy for the whole message, to paste into an issue or a chat with the
/// agent. Use it in place of `Notification::error`; `.title()` and
/// `.action()` chain as before.
pub fn error(message: impl Into<SharedString>) -> Notification {
    let full: SharedString = message.into();
    let (summary, details) = split_details(&full);
    let open = Rc::new(Cell::new(false));
    let id = NEXT_ERROR.fetch_add(1, Ordering::Relaxed);
    Notification::error(summary).content(move |_, _, cx| {
        let theme = cx.theme().clone();
        let expanded = open.get();
        let toggle = open.clone();
        v_flex()
            .gap_1()
            .pt_1()
            .when_some(details.clone().filter(|_| expanded), |el, details| {
                el.child(
                    div()
                        .id(("error-details", id))
                        .max_h(rems(10.))
                        .overflow_y_scroll()
                        .p_2()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .children(details.lines().map(|line| div().child(line.to_owned()))),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .when(details.is_some(), |el| {
                        el.child(
                            Button::new(("error-details-toggle", id))
                                .ghost()
                                .xsmall()
                                .icon(if expanded { IconName::ChevronDown } else { IconName::ChevronRight })
                                .label(if expanded { "Hide details" } else { "Details" })
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    toggle.set(!toggle.get());
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Clipboard::new(("error-copy", id))
                            .label("Copy")
                            .accessibility_label("Copy the error")
                            .value(full.clone()),
                    ),
            )
            .into_any_element()
    })
}

static NEXT_ERROR: AtomicU64 = AtomicU64::new(0);

/// Splits an error message into what the toast shows and what "Details"
/// shows: the first line of a multi-line message, or the first sentence of
/// a long one (the whole text then goes under Details).
pub fn split_details(message: &str) -> (SharedString, Option<SharedString>) {
    let message = message.trim();
    if let Some((first, rest)) = message.split_once('\n') {
        let rest = rest.trim();
        let first = first.trim();
        if !first.is_empty() && !rest.is_empty() {
            return (first.to_owned().into(), Some(rest.to_owned().into()));
        }
    }
    if message.chars().count() <= SUMMARY_MAX {
        return (message.to_owned().into(), None);
    }
    let sentence = message.find(". ").map(|end| &message[..=end]).filter(|s| s.chars().count() <= SUMMARY_MAX);
    let summary = match sentence {
        Some(sentence) => sentence.to_owned(),
        None => {
            let cut: String = message.chars().take(SUMMARY_MAX).collect();
            let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head).trim_end();
            format!("{cut}…")
        }
    };
    (summary.into(), Some(message.to_owned().into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_errors_keep_a_line_in_view_and_the_rest_under_details() {
        assert_eq!(split_details("Couldn’t push."), ("Couldn’t push.".into(), None));
        let (summary, details) = split_details("git push failed\nremote: rejected\nhint: pull first\n");
        assert_eq!(summary, "git push failed");
        assert_eq!(details.as_deref(), Some("remote: rejected\nhint: pull first"));
        let long = format!("The agent stopped. {}", "x ".repeat(200));
        let (summary, details) = split_details(&long);
        assert_eq!(summary, "The agent stopped.");
        assert_eq!(details.as_deref(), Some(long.trim()));
        let words = "word ".repeat(100);
        let (summary, details) = split_details(&words);
        assert!(summary.ends_with('…') && summary.chars().count() <= SUMMARY_MAX + 1, "{summary}");
        assert!(details.is_some());
    }

    fn thread(title: &str) -> Thread {
        Thread { id: ThreadId::new(), title: title.into(), ..Default::default() }
    }

    fn request(kind: RequestKind) -> PendingRequest {
        PendingRequest {
            item: ItemId::new(),
            request: AgentRequest { id: RequestId::new(), provider_ref: String::new(), kind, resolution: None, choices: Vec::new() },
            created_ms: 0,
        }
    }

    fn command(cmd: &str) -> PendingRequest {
        request(RequestKind::Command { command: cmd.into(), cwd: String::new(), reason: String::new() })
    }

    #[test]
    fn transitions_notify_once_and_never_on_first_load() {
        let prefs = NotificationSettings::default();
        let mut tracker = Tracker::default();
        let mut a = thread("Fix the parser");
        a.status = ThreadStatus::Waiting;
        a.pending = vec![command("cargo test")];
        assert!(tracker.observe([&a].into_iter(), &prefs, |_| false).is_empty(), "first load is quiet");

        // The same request again: nothing new.
        assert!(tracker.observe([&a].into_iter(), &prefs, |_| false).is_empty());

        // A second request on the same thread is new.
        a.pending.push(command("cargo build"));
        let notes = tracker.observe([&a].into_iter(), &prefs, |_| false);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, NoteKind::NeedsYou);
        assert!(notes[0].detail.contains("cargo build"), "{}", notes[0].detail);

        // Working → unread result is a finish.
        a.pending.clear();
        a.status = ThreadStatus::Running;
        assert!(tracker.observe([&a].into_iter(), &prefs, |_| false).is_empty());
        a.status = ThreadStatus::Idle;
        a.unread = true;
        let notes = tracker.observe([&a].into_iter(), &prefs, |_| false);
        assert_eq!(notes.iter().map(|n| n.kind).collect::<Vec<_>>(), vec![NoteKind::Finished]);
    }

    #[test]
    fn what_you_are_looking_at_and_what_you_silenced_stay_quiet() {
        let mut prefs = NotificationSettings::default();
        let mut tracker = Tracker::default();
        let mut a = thread("Open thread");
        let mut b = thread("Snoozed thread");
        let mut c = thread("Background thread");
        tracker.observe([&a, &b, &c].into_iter(), &prefs, |_| false);
        b.snoozed_until = Some(u64::MAX);
        for t in [&mut a, &mut b, &mut c] {
            t.status = ThreadStatus::Failed { message: "boom".into() };
        }
        let looking = a.id;
        let notes = tracker.observe([&a, &b, &c].into_iter(), &prefs, |id| id == looking);
        assert_eq!(notes.iter().map(|n| n.thread).collect::<Vec<_>>(), vec![c.id]);

        // Turned off in settings: nothing.
        prefs.requests = false;
        c.status = ThreadStatus::Waiting;
        c.pending = vec![command("rm -rf target")];
        assert!(tracker.observe([&a, &b, &c].into_iter(), &prefs, |_| false).is_empty());
    }

    #[test]
    fn bursts_fold_into_one_notification() {
        let (a, b, c) = (ThreadId::new(), ThreadId::new(), ThreadId::new());
        let note = |thread, kind, title: &str| Note { thread, kind, title: title.into(), detail: "d".into() };
        let one = summarize(&[note(a, NoteKind::Finished, "A")]).unwrap();
        assert_eq!((one.title.as_str(), one.open), ("A", Some(a)));

        let same = summarize(&[note(a, NoteKind::NeedsYou, "A"), note(b, NoteKind::NeedsYou, "B")]).unwrap();
        assert_eq!(same.title, "2 threads need you");
        assert_eq!(same.open, None, "a burst opens the Inbox");

        // One thread finishing and then asking keeps the question.
        let mixed = summarize(&[
            note(a, NoteKind::Finished, "A"),
            note(a, NoteKind::NeedsYou, "A"),
            note(b, NoteKind::Failed, "B"),
            note(c, NoteKind::Finished, "C"),
        ])
        .unwrap();
        assert_eq!(mixed.kind, NoteKind::NeedsYou);
        assert_eq!(mixed.title, "1 needs you · 1 failed · 1 finished");
        assert_eq!(mixed.body, "A, B, C");
        assert!(summarize(&[]).is_none());
    }

    #[test]
    fn a_usage_limit_is_a_wait_not_a_failure() {
        let prefs = NotificationSettings::default();
        let mut tracker = Tracker::default();
        let mut a = thread("Fix the parser");
        let mut b = thread("Write the docs");
        a.status = ThreadStatus::Running;
        b.status = ThreadStatus::Running;
        tracker.observe([&a, &b].into_iter(), &prefs, |_| false);
        a.status = ThreadStatus::RateLimited { resets_ms: 0 };
        b.status = ThreadStatus::RateLimited { resets_ms: 0 };
        let notes = tracker.observe([&a, &b].into_iter(), &prefs, |_| false);
        assert_eq!(notes.iter().map(|n| n.kind).collect::<Vec<_>>(), [NoteKind::Quota, NoteKind::Quota]);
        assert_eq!(notes[0].detail, "Waiting for the usage limit. Resets soon.");
        // A burst of them doesn't read as failed turns.
        let burst = summarize(&notes).unwrap();
        assert_eq!((burst.kind, burst.title.as_str()), (NoteKind::Quota, "2 threads wait for the usage limit"));
        // A failure stays a failure, and ranks above the wait.
        let c = ThreadId::new();
        let failed = Note { thread: c, kind: NoteKind::Failed, title: "C".into(), detail: "boom".into() };
        let mixed = summarize(&[notes[0].clone(), failed]).unwrap();
        assert_eq!((mixed.kind, mixed.title.as_str()), (NoteKind::Failed, "1 failed · 1 waiting for the usage limit"));
        // The failures setting covers limits too.
        let quiet = NotificationSettings { failed: false, ..prefs };
        a.status = ThreadStatus::Running;
        tracker.observe([&a].into_iter(), &quiet, |_| false);
        a.status = ThreadStatus::RateLimited { resets_ms: 0 };
        assert!(tracker.observe([&a].into_iter(), &quiet, |_| false).is_empty());
    }
}
