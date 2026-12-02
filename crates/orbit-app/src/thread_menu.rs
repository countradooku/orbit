//! The thread menu: one definition used by the sidebar's context menu (and
//! its Shift+F10), and the thread header's overflow menu, so both always
//! offer the same commands with the same words.
//!
//! Commands that take a thread out of the list (settle, snooze, archive,
//! unpin, discard the draft) leave an undo notice ([`crate::undo`]).

use chrono::{Datelike, Duration as Days, Local, NaiveTime, TimeZone, Weekday};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::date_picker::{DatePicker, DatePickerEvent, DatePickerState};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::time_field::TimePrecision;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::undo;

fn patch(app: &Entity<AppState>, id: ThreadId, patch: ThreadPatch, window: &mut Window, cx: &mut App) {
    app.update(cx, |app, cx| app.run(Command::UpdateThread { id, patch }, window, cx));
}

/// Snooze presets in local time: (label, Unix ms). Presets already in the
/// past (an evening that has begun) are left out.
pub fn snooze_presets() -> Vec<(&'static str, u64)> {
    let now = Local::now();
    let at = |date: chrono::NaiveDate, hour: u32| {
        Local
            .from_local_datetime(&date.and_time(NaiveTime::from_hms_opt(hour, 0, 0).unwrap()))
            .single()
            .map(|t| t.timestamp_millis() as u64)
    };
    let mut out = vec![
        ("For 1 hour", (now + Days::hours(1)).timestamp_millis() as u64),
        ("For 3 hours", (now + Days::hours(3)).timestamp_millis() as u64),
    ];
    if let Some(evening) = at(now.date_naive(), 18)
        && evening > now.timestamp_millis() as u64 + 30 * 60_000
    {
        out.push(("Until this evening", evening));
    }
    if let Some(tomorrow) = at(now.date_naive() + Days::days(1), 9) {
        out.push(("Until tomorrow morning", tomorrow));
    }
    let days_to_monday = (7 - now.weekday().num_days_from_monday()) % 7;
    let monday = now.date_naive() + Days::days(if days_to_monday == 0 { 7 } else { days_to_monday as i64 });
    if monday.weekday() == Weekday::Mon
        && let Some(monday) = at(monday, 9)
    {
        out.push(("Until Monday morning", monday));
    }
    out
}

/// "until 18:00" today, "until Tue 09:00" within the week, the date after.
pub fn until_label(until_ms: u64) -> String {
    let Some(at) = Local.timestamp_millis_opt(until_ms as i64).single() else { return String::new() };
    let days = (at.date_naive() - Local::now().date_naive()).num_days();
    if days == 0 {
        format!("until {}", at.format("%H:%M"))
    } else if days < 7 {
        format!("until {}", at.format("%a %H:%M"))
    } else {
        format!("until {}", at.format("%a %-d %b, %H:%M"))
    }
}

/// Snoozes `threads` until `until`, with an undo notice.
pub fn snooze(app: &Entity<AppState>, threads: &[Thread], until: u64, window: &mut Window, cx: &mut App) {
    let patch = ThreadPatch { snooze_until: Some(Some(until)), ..Default::default() };
    undo::patch_with_undo(app, threads, patch, "Snoozed", Some(until_label(until)), window, cx);
}

/// The longest snooze a typed length gives: a year.
const MAX_SNOOZE_SECONDS: f64 = 366.0 * 86_400.0;

/// A duration as people type it: `90` (minutes), `45m`, `2h`, `1.5h`,
/// `1h30m`, `3d`, `1w`, `2 hours`; at most a year (longer, or `inf`, would
/// overflow the clock).
pub fn parse_duration(text: &str) -> Option<Days> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return None;
    }
    let bounded = |seconds: f64, least: f64| {
        (seconds.is_finite() && seconds >= least && seconds <= MAX_SNOOZE_SECONDS).then(|| Days::seconds(seconds as i64))
    };
    if let Ok(minutes) = text.parse::<f64>() {
        return bounded(minutes * 60.0, f64::MIN_POSITIVE);
    }
    fn unit_seconds(unit: &str) -> Option<f64> {
        Some(match unit {
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0,
            "d" | "day" | "days" => 86_400.0,
            "w" | "wk" | "week" | "weeks" => 604_800.0,
            _ => return None,
        })
    }
    let mut total = 0.0;
    let mut number = String::new();
    let mut unit = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_digit() || c == '.' {
            if !unit.is_empty() {
                total += number.parse::<f64>().ok()? * unit_seconds(&unit)?;
                number.clear();
                unit.clear();
            }
            number.push(c);
        } else if c.is_alphabetic() {
            if number.is_empty() {
                return None;
            }
            unit.push(c);
        } else if !c.is_whitespace() && c != ',' {
            return None;
        }
    }
    if number.is_empty() || unit.is_empty() {
        return None;
    }
    total += number.parse::<f64>().ok()? * unit_seconds(&unit)?;
    bounded(total, 60.0)
}

/// "2h 30m" for a snooze's length.
fn duration_label(duration: Days) -> String {
    match duration.num_minutes().max(1) {
        m if m < 60 => format!("{m}m"),
        m if m < 24 * 60 => match m % 60 {
            0 => format!("{}h", m / 60),
            rest => format!("{}h {rest}m", m / 60),
        },
        m => match (m / 60) % 24 {
            0 => format!("{}d", m / 1440),
            hours => format!("{}d {hours}h", m / 1440),
        },
    }
}

/// Which field of the custom snooze the user filled in last.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SnoozeSource {
    Duration,
    Date,
}

/// The custom snooze dialog's fields: a length, or a date and time.
struct CustomSnooze {
    duration: Entity<InputState>,
    date: Entity<DatePickerState>,
    source: SnoozeSource,
    _subscriptions: Vec<Subscription>,
}

impl CustomSnooze {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let duration = cx.new(|cx| InputState::new(window, cx).placeholder("2h, 90m, 3d…"));
        let date = cx.new(|cx| DatePickerState::new(window, cx).time_precision(TimePrecision::Minute).date_format("%a %-d %b %Y"));
        let subscriptions = vec![
            cx.subscribe(&duration, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.source = SnoozeSource::Duration;
                    cx.notify();
                }
            }),
            cx.subscribe(&date, |this, _, _: &DatePickerEvent, cx| {
                this.source = SnoozeSource::Date;
                cx.notify();
            }),
        ];
        let focus = duration.clone();
        window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
        Self { duration, date, source: SnoozeSource::Duration, _subscriptions: subscriptions }
    }

    /// When the snooze ends (Unix ms), or why it can't.
    fn until(&self, cx: &App) -> Result<u64, &'static str> {
        let now = Local::now();
        match self.source {
            SnoozeSource::Duration => {
                let text = self.duration.read(cx).value().to_string();
                if text.trim().is_empty() {
                    return Err("Type how long, or pick a date and time.");
                }
                let duration = parse_duration(&text).ok_or("Write a length like 45m, 2h or 3d, up to a year.")?;
                Ok((now + duration).timestamp_millis() as u64)
            }
            SnoozeSource::Date => {
                let picked = self.date.read(cx).date_time().start().ok_or("Pick a date and time.")?;
                let date = chrono::NaiveDate::from_ymd_opt(picked.year() as i32, picked.month() as u32, picked.day() as u32)
                    .ok_or("Pick a date and time.")?;
                let time = NaiveTime::from_hms_opt(picked.hour() as u32, picked.minute() as u32, 0).ok_or("Pick a date and time.")?;
                let at = Local.from_local_datetime(&date.and_time(time)).earliest().ok_or("That time doesn’t exist here.")?;
                if at <= now {
                    return Err("Pick a time in the future.");
                }
                Ok(at.timestamp_millis() as u64)
            }
        }
    }
}

impl Render for CustomSnooze {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (line, color) = match self.until(cx) {
            Ok(until) => {
                let length = Days::milliseconds(until as i64 - Local::now().timestamp_millis());
                let when = until_label(until);
                (format!("Wakes {} · in {}", when.trim_start_matches("until "), duration_label(length)), theme.foreground)
            }
            Err(why) => (why.to_owned(), theme.muted_foreground),
        };
        let field = |label: &'static str, active: bool| {
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active { theme.foreground } else { theme.muted_foreground })
                .child(label)
        };
        v_flex()
            .gap_3()
            .child(v_flex().gap_1p5().child(field("For", self.source == SnoozeSource::Duration)).child(Input::new(&self.duration)))
            .child(
                v_flex()
                    .gap_1p5()
                    .child(field("Or until", self.source == SnoozeSource::Date))
                    .child(DatePicker::new(&self.date).placeholder("Pick a date and time")),
            )
            .child(div().text_sm().text_color(color).child(line))
            .child(div().text_xs().text_color(theme.muted_foreground).child("It wakes early if it needs you or fails."))
    }
}

/// Asks how long to snooze `threads`, as a length or a date and time.
pub fn custom_snooze(app: Entity<AppState>, threads: Vec<Thread>, window: &mut Window, cx: &mut App) {
    if threads.is_empty() {
        return;
    }
    let form = cx.new(|cx| CustomSnooze::new(window, cx));
    let title = match threads.as_slice() {
        [one] => format!("Snooze “{}”", crate::thread::display_title(one)),
        many => format!("Snooze {} threads", many.len()),
    };
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (form_ok, app, threads) = (form.clone(), app.clone(), threads.clone());
        let valid = form.read(cx).until(cx).is_ok();
        dialog
            .title(title.clone())
            .w(px(400.))
            .child(form.clone())
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("snooze").primary().label("Snooze").disabled(!valid))),
            )
            .on_ok(move |_, window, cx| {
                let Ok(until) = form_ok.read(cx).until(cx) else { return false };
                snooze(&app, &threads, until, window, cx);
                true
            })
    });
}

pub fn rename(app: Entity<AppState>, thread: &Thread, window: &mut Window, cx: &mut App) {
    let id = thread.id;
    let input = cx.new(|cx| InputState::new(window, cx).default_value(thread.title.clone()));
    let focus = input.clone();
    window.defer(cx, move |window, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    crate::ui::open_dialog(window, cx, move |dialog, _, _| {
        let (input, app) = (input.clone(), app.clone());
        dialog
            .title("Rename thread")
            .w(px(420.))
            .child(Input::new(&input))
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("rename").primary().label("Rename"))),
            )
            .on_ok(move |_, window, cx| {
                let title = input.read(cx).value().trim().to_owned();
                if title.is_empty() {
                    return false;
                }
                patch(&app, id, ThreadPatch { title: Some(title), ..Default::default() }, window, cx);
                true
            })
    });
}

/// Deletes a thread, asking first unless Settings › General turned the
/// confirmation off; the dialog says what happens to its worktree.
pub fn confirm_delete(app: Entity<AppState>, thread: &Thread, window: &mut Window, cx: &mut App) {
    crate::project::worktrees::confirm_delete(app, thread, window, cx);
}

/// Throws the thread's unsent draft away, with an undo that puts it back.
pub fn discard_draft(app: &Entity<AppState>, thread: &Thread, window: &mut Window, cx: &mut App) {
    let target = DraftTarget::Thread(thread.id);
    let Some(draft) = app.read(cx).state().drafts.get(&target).cloned() else { return };
    let empty = Draft { text: String::new(), attachments: Vec::new(), updated_ms: 0 };
    app.update(cx, |app, cx| app.run(Command::SaveDraft { target, draft: empty }, window, cx));
    let text = format!("Discarded the draft in “{}”", crate::thread::display_title(thread));
    undo::offer(app, text, vec![Command::SaveDraft { target, draft }], window, cx);
}

/// Writes the thread a new title from its conversation.
pub fn regenerate_title(app: &Entity<AppState>, id: ThreadId, window: &mut Window, cx: &mut App) {
    app.update(cx, |app, cx| app.run(Command::RegenerateTitle { thread: id }, window, cx));
}

/// A menu item's command.
type MenuAction = Box<dyn Fn(&mut Window, &mut App)>;

/// Builds the thread's menu into `menu`.
pub fn build(menu: PopupMenu, app: &Entity<AppState>, thread: &Thread, project_path: Option<String>, cx: &App) -> PopupMenu {
    let id = thread.id;
    let t = thread.clone();
    let state = app.read(cx).state();
    let item = |label: &'static str, icon: Lucide, f: MenuAction| {
        PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| f(window, cx))
    };
    // A patch that takes the thread out of the list, with an undo notice.
    let undoable = |verb: &'static str, change: ThreadPatch| -> MenuAction {
        let (app, t) = (app.clone(), t.clone());
        Box::new(move |window, cx| undo::patch_with_undo(&app, std::slice::from_ref(&t), change.clone(), verb, None, window, cx))
    };
    let beside = id.0;
    let mut menu = menu
        .item(
            PopupMenuItem::new("Open beside")
                .icon(Lucide::Columns2)
                .on_click(move |_, window, cx| {
                    window.dispatch_action(Box::new(crate::actions::OpenThreadBeside { thread: beside }), cx)
                }),
        )
        .separator();
    // "New thread in this worktree", "New thread on {branch}".
    for (label, same_worktree) in crate::project::picker::new_thread_commands(thread) {
        let action = crate::project::picker::NewThreadFrom { thread: id.0, same_worktree };
        menu = menu.item(PopupMenuItem::new(label).icon(Lucide::MessageSquarePlus).on_click(move |_, window, cx| {
            window.dispatch_action(Box::new(action.clone()), cx)
        }));
    }
    // Its side chat, when it has one.
    if state.threads.values().any(|s| s.side && s.parent == Some(id)) {
        menu = menu.item(
            PopupMenuItem::new("Show side chat")
                .icon(Lucide::MessagesSquare)
                .on_click(move |_, _, cx| crate::thread::side::show(id, cx)),
        );
    }
    let a = app.clone();
    menu = menu.item(item(
        "Rename…",
        Lucide::Pencil,
        Box::new({
            let t = t.clone();
            move |window, cx| rename(a.clone(), &t, window, cx)
        }),
    ));
    if thread.turns > 0 {
        let a = app.clone();
        menu = menu.item(item("Regenerate title", Lucide::Sparkles, Box::new(move |window, cx| regenerate_title(&a, id, window, cx))));
    }
    menu = if thread.pinned {
        menu.item(item("Unpin", Lucide::PinOff, undoable("Unpinned", ThreadPatch { pinned: Some(false), ..Default::default() })))
    } else {
        let a = app.clone();
        menu.item(item(
            "Pin",
            Lucide::Pin,
            Box::new(move |window, cx| patch(&a, id, ThreadPatch { pinned: Some(true), ..Default::default() }, window, cx)),
        ))
    };
    menu = if thread.settled_ms.is_some() {
        let a = app.clone();
        menu.item(item(
            "Bring back",
            Lucide::ListChecks,
            Box::new(move |window, cx| patch(&a, id, ThreadPatch { settled: Some(false), ..Default::default() }, window, cx)),
        ))
    } else {
        menu.item(item("Settle", Lucide::ListChecks, undoable("Settled", ThreadPatch { settled: Some(true), ..Default::default() })))
    };
    if thread.snoozed_until.is_some() {
        let a = app.clone();
        menu = menu.item(item(
            "Wake now",
            Lucide::Clock,
            Box::new(move |window, cx| patch(&a, id, ThreadPatch { snooze_until: Some(None), ..Default::default() }, window, cx)),
        ));
    }
    menu = menu.label("Snooze");
    for (label, until) in snooze_presets() {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| snooze(&a, std::slice::from_ref(&t), until, window, cx)));
    }
    if let ThreadStatus::RateLimited { resets_ms } = thread.status
        && resets_ms > 0
    {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(
            PopupMenuItem::new("Until the quota resets")
                .on_click(move |_, window, cx| snooze(&a, std::slice::from_ref(&t), resets_ms, window, cx)),
        );
    }
    {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(PopupMenuItem::new("Custom…").on_click(move |_, window, cx| custom_snooze(a.clone(), vec![t.clone()], window, cx)));
    }
    menu = menu.separator();
    if !thread.unread && thread.turns > 0 && !thread.status.is_busy() {
        let a = app.clone();
        menu = menu.item(PopupMenuItem::new("Mark unread").icon(Lucide::Mail).on_click(move |_, window, cx| {
            patch(&a, id, ThreadPatch { unread: Some(true), ..Default::default() }, window, cx)
        }));
    }
    if let Some(project) = thread.project {
        let only = crate::prefs::get(cx).sidebar_projects == [project.0];
        let label = if only { "Show every project" } else { "Show only this project" };
        menu = menu.item(PopupMenuItem::new(label).icon(Lucide::ListFilter).on_click(move |_, _, cx| {
            crate::prefs::update(cx, |p| p.sidebar_projects = if only { Vec::new() } else { vec![project.0] })
        }));
    }
    let id_text = id.to_string();
    menu = menu.item(PopupMenuItem::new("Copy thread ID").icon(gpui_kit::component::IconName::Copy).on_click(
        move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(id_text.clone())),
    ));
    if let Some(path) = thread.workspace.worktree.clone().or(project_path) {
        menu = menu.item(PopupMenuItem::new("Copy path").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))
        }));
    }
    if let Some(branch) = thread.workspace.branch.clone() {
        menu = menu.item(PopupMenuItem::new("Copy branch").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(branch.clone()))
        }));
    }
    let has_draft = state.drafts.get(&DraftTarget::Thread(id)).is_some_and(|d| !d.text.trim().is_empty() || !d.attachments.is_empty());
    if has_draft {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(PopupMenuItem::new("Discard draft").on_click(move |_, window, cx| discard_draft(&a, &t, window, cx)));
    }
    menu = menu.separator();
    menu = if thread.archived {
        let a = app.clone();
        menu.item(item(
            "Unarchive",
            Lucide::Archive,
            Box::new(move |window, cx| patch(&a, id, ThreadPatch { archived: Some(false), ..Default::default() }, window, cx)),
        ))
    } else {
        menu.item(item("Archive", Lucide::Archive, undoable("Archived", ThreadPatch { archived: Some(true), ..Default::default() })))
    };
    let a = app.clone();
    // The ellipsis promises a confirmation; without one, Delete acts at once.
    let label = if crate::settings::get(cx).general.confirm_delete { "Delete…" } else { "Delete" };
    menu.item(item(label, Lucide::Trash, Box::new(move |window, cx| confirm_delete(a.clone(), &t, window, cx))))
}

#[cfg(test)]
mod tests {
    use super::{duration_label, parse_duration};
    use chrono::Duration;

    #[test]
    fn durations_read_as_people_type_them() {
        assert_eq!(parse_duration("90"), Some(Duration::minutes(90)));
        assert_eq!(parse_duration("45m"), Some(Duration::minutes(45)));
        assert_eq!(parse_duration("2h"), Some(Duration::hours(2)));
        assert_eq!(parse_duration("1.5h"), Some(Duration::minutes(90)));
        assert_eq!(parse_duration("1h30m"), Some(Duration::minutes(90)));
        assert_eq!(parse_duration("1h 30m"), Some(Duration::minutes(90)));
        assert_eq!(parse_duration("2 hours"), Some(Duration::hours(2)));
        assert_eq!(parse_duration("3d"), Some(Duration::days(3)));
        assert_eq!(parse_duration("1w"), Some(Duration::weeks(1)));
        for bad in ["", "soon", "h", "2x", "-3h", "0", "0m", "3"] {
            let parsed = parse_duration(bad);
            assert!(parsed.is_none() || bad == "3", "{bad}: {parsed:?}");
        }
        assert_eq!(parse_duration("3"), Some(Duration::minutes(3)));
        // Past a year, or not a number at all: refused, never a panic.
        assert_eq!(parse_duration("52w"), Some(Duration::weeks(52)));
        for huge in ["inf", "-inf", "NaN", "1e12", "99999999999999d", "53w", "1e400m"] {
            assert_eq!(parse_duration(huge), None, "{huge}");
        }
    }

    #[test]
    fn lengths_are_short() {
        assert_eq!(duration_label(Duration::minutes(45)), "45m");
        assert_eq!(duration_label(Duration::minutes(150)), "2h 30m");
        assert_eq!(duration_label(Duration::hours(26)), "1d 2h");
        assert_eq!(duration_label(Duration::days(3)), "3d");
    }
}
