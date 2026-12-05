//! The thread menu: one definition used by the sidebar's context menu (and
//! its Shift+F10), and the thread header's overflow menu, so both always
//! offer the same commands with the same words.
//!
//! Commands that take a thread out of the list (settle, snooze, archive,
//! unpin, discard the draft) leave an undo notice ([`crate::undo`]).

use chrono::{Datelike, Duration as Days, Local, NaiveTime, TimeZone};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::date_picker::{DatePicker, DatePickerEvent, DatePickerState};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::time_field::TimePrecision;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::t;
use crate::assets::Lucide;
use crate::undo;

fn patch(app: &Entity<AppState>, id: ThreadId, patch: ThreadPatch, window: &mut Window, cx: &mut App) {
    app.update(cx, |app, cx| app.run(Command::UpdateThread { id, patch }, window, cx));
}

/// The host's snooze presets (Settings › Threads) in local time: (label,
/// Unix ms). Presets already in the past (an evening that has begun) are
/// left out.
pub fn snooze_presets(presets: &[SnoozePreset]) -> Vec<(String, u64)> {
    let now = Local::now();
    presets.iter().filter_map(|p| Some((preset_label(p), resolve_preset(p, now)?))).collect()
}

/// When a preset ends, from `now`; `None` when its time today has passed
/// (or is less than half an hour away).
pub fn resolve_preset<Tz: TimeZone>(preset: &SnoozePreset, now: chrono::DateTime<Tz>) -> Option<u64> {
    let zone = now.timezone();
    let at = |date: chrono::NaiveDate, hour: u8, minute: u8| {
        let time = NaiveTime::from_hms_opt(u32::from(hour), u32::from(minute), 0)?;
        zone.from_local_datetime(&date.and_time(time)).earliest().map(|t| t.timestamp_millis() as u64)
    };
    let now_ms = now.timestamp_millis() as u64;
    let today = now.date_naive();
    match *preset {
        SnoozePreset::For { minutes } => Some(now_ms + u64::from(minutes) * 60_000),
        SnoozePreset::At { days, hour, minute } => {
            let until = at(today + Days::days(i64::from(days)), hour, minute)?;
            (until > now_ms + 30 * 60_000).then_some(until)
        }
        SnoozePreset::Weekday { weekday, hour, minute } => {
            let ahead = (i64::from(weekday) - i64::from(today.weekday().num_days_from_monday())).rem_euclid(7);
            at(today + Days::days(if ahead == 0 { 7 } else { ahead }), hour, minute)
        }
    }
}

const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// A preset as the snooze menu names it.
pub fn preset_label(preset: &SnoozePreset) -> String {
    let clock = |hour: u8, minute: u8| format!("{hour:02}:{minute:02}");
    match *preset {
        SnoozePreset::For { minutes } => match minutes {
            m if m % (24 * 60) == 0 => plural(m / (24 * 60), "day"),
            m if m % 60 == 0 => plural(m / 60, "hour"),
            m => plural(m, "minute"),
        },
        SnoozePreset::At { days: 0, hour: 18, minute: 0 } => "Until this evening".into(),
        SnoozePreset::At { days: 0, hour, minute } => format!("Until {} today", clock(hour, minute)),
        SnoozePreset::At { days: 1, hour: 9, minute: 0 } => "Until tomorrow morning".into(),
        SnoozePreset::At { days: 1, hour, minute } => format!("Until tomorrow at {}", clock(hour, minute)),
        SnoozePreset::At { days, hour, minute } => format!("For {days} days, until {}", clock(hour, minute)),
        SnoozePreset::Weekday { weekday, hour: 9, minute: 0 } => format!("Until {} morning", WEEKDAYS[usize::from(weekday % 7)]),
        SnoozePreset::Weekday { weekday, hour, minute } => {
            format!("Until {} at {}", WEEKDAYS[usize::from(weekday % 7)], clock(hour, minute))
        }
    }
}

fn plural(n: u32, unit: &str) -> String {
    if n == 1 { format!("For 1 {unit}") } else { format!("For {n} {unit}s") }
}

/// A preset as people type it in Settings › Threads: a length (`2h`,
/// `90m`, `3d`), a time today (`18:00`), `tomorrow 9:00`, or a weekday and
/// time (`mon 9:00`, `friday 16:30`).
pub fn parse_preset(text: &str) -> Option<SnoozePreset> {
    let text = text.trim().to_lowercase();
    let mut words = text.split_whitespace();
    let first = words.next()?;
    let rest: Vec<&str> = words.collect();
    let time = |t: &str| -> Option<(u8, u8)> {
        let (h, m) = t.split_once(':').unwrap_or((t, "0"));
        let (h, m): (u8, u8) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60).then_some((h, m))
    };
    let one = |rest: &[&str]| match rest {
        [t] => time(t),
        [] => Some((9, 0)),
        _ => None,
    };
    if first == "tomorrow" {
        let (hour, minute) = one(&rest)?;
        return Some(SnoozePreset::At { days: 1, hour, minute });
    }
    if first == "today" {
        let [t] = rest.as_slice() else { return None };
        let (hour, minute) = time(t)?;
        return Some(SnoozePreset::At { days: 0, hour, minute });
    }
    if first.len() >= 3
        && let Some(weekday) = WEEKDAYS.iter().position(|d| d.to_lowercase().starts_with(first))
    {
        let (hour, minute) = one(&rest)?;
        return Some(SnoozePreset::Weekday { weekday: weekday as u8, hour, minute });
    }
    if rest.is_empty() && first.contains(':') {
        let (hour, minute) = time(first)?;
        return Some(SnoozePreset::At { days: 0, hour, minute });
    }
    let minutes = parse_duration(&text)?.num_minutes();
    let preset = SnoozePreset::For { minutes: u32::try_from(minutes).ok()? };
    preset.is_valid().then_some(preset)
}

/// "until 18:00" today, "until Tue 09:00" within the week, the date after;
/// "until woken" for an indefinite snooze.
pub fn until_label(until_ms: u64) -> String {
    if until_ms == SNOOZE_INDEFINITELY {
        return "until woken".into();
    }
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

/// Throws the new-thread composer's unsent message away, with an undo
/// that puts it back.
pub fn discard_home_draft(app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    let target = DraftTarget::Home;
    let Some(draft) = app.read(cx).state().drafts.get(&target).cloned() else { return };
    let empty = Draft { text: String::new(), attachments: Vec::new(), updated_ms: 0 };
    app.update(cx, |app, cx| app.run(Command::SaveDraft { target, draft: empty }, window, cx));
    undo::offer(app, "Discarded the unsent draft".to_owned(), vec![Command::SaveDraft { target, draft }], window, cx);
}

/// Writes the thread a new title from its conversation.
pub fn regenerate_title(app: &Entity<AppState>, id: ThreadId, window: &mut Window, cx: &mut App) {
    app.update(cx, |app, cx| app.run(Command::RegenerateTitle { thread: id }, window, cx));
}

/// Archives `threads`: asks first when Settings › Threads says so,
/// otherwise at once with an undo notice.
pub fn archive(app: &Entity<AppState>, threads: Vec<Thread>, window: &mut Window, cx: &mut App) {
    if threads.is_empty() {
        return;
    }
    let patch = ThreadPatch { archived: Some(true), ..Default::default() };
    if !app.read(cx).state().threads_state.prefs.confirm_archive {
        undo::patch_with_undo(app, &threads, patch, "Archived", None, window, cx);
        return;
    }
    let title = match threads.as_slice() {
        [one] => format!("Archive “{}”?", crate::thread::display_title(one)),
        many => format!("Archive {} threads?", many.len()),
    };
    let app = app.clone();
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (app, threads, patch) = (app.clone(), threads.clone(), patch.clone());
        dialog
            .title(title.clone())
            .w(px(420.))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Archived threads leave the sidebar. Settings › Threads lists them, to bring back or delete."),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("archive").primary().label("Archive"))),
            )
            .on_ok(move |_, window, cx| {
                for thread in &threads {
                    patch_one(&app, thread.id, patch.clone(), window, cx);
                }
                true
            })
    });
}

fn patch_one(app: &Entity<AppState>, id: ThreadId, change: ThreadPatch, window: &mut Window, cx: &mut App) {
    patch(app, id, change, window, cx);
}

/// What to share for a thread: its pull request's address when it has
/// one, otherwise its `orbit://` link.
pub fn reference(thread: &Thread) -> String {
    match pull_request_url(thread) {
        Some(url) => url.to_owned(),
        None => thread_link(thread.id),
    }
}

/// The thread's own `orbit://` link.
pub fn thread_link(thread: ThreadId) -> String {
    format!("orbit://thread/{thread}")
}

/// The address of the thread's pull request, when one is linked.
pub fn pull_request_url(thread: &Thread) -> Option<&str> {
    thread.links.iter().find(|l| l.kind == LinkKind::PullRequest).map(|l| l.url.as_str())
}

/// Moves `thread` to another project, chosen in a dialog: its conversation
/// and link stay, its next turn runs in that project's folder, files stay
/// where they are.
pub fn move_to_project(app: Entity<AppState>, thread: &Thread, window: &mut Window, cx: &mut App) {
    let id = thread.id;
    let mut projects: Vec<(ProjectId, String, String)> = app
        .read(cx)
        .state()
        .projects
        .iter()
        .filter(|p| Some(p.id) != thread.project)
        .map(|p| (p.id, p.name.clone(), p.path.clone()))
        .collect();
    projects.sort_by_key(|(_, name, _)| name.to_lowercase());
    let title = format!("Move “{}” to…", crate::thread::display_title(thread));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let mut list = v_flex().gap_0p5();
        if projects.is_empty() {
            list = list.child(div().text_sm().text_color(theme.muted_foreground).child("There is no other project to move it to."));
        }
        for (project, name, path) in &projects {
            let (app, project) = (app.clone(), *project);
            list = list.child(
                Button::new(("move-to", project.0))
                    .ghost()
                    .w_full()
                    .justify_start()
                    .accessibility_label(format!("{name}, {path}"))
                    .child(
                        v_flex()
                            .items_start()
                            .child(div().text_sm().child(name.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(path.clone())),
                    )
                    .on_click(move |_, window, cx| {
                        use gpui_kit::component::WindowExt as _;
                        let command = Command::Threads(ThreadsCommand::MoveToProject { thread: id, project });
                        app.update(cx, |app, cx| app.run(command, window, cx));
                        window.close_dialog(cx);
                    }),
            );
        }
        dialog
            .title(title.clone())
            .w(px(460.))
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_sm().text_color(theme.muted_foreground).child(
                        "The conversation and its link stay. The next turn runs in the chosen project’s folder; files already changed stay where they are.",
                    ))
                    .child(list),
            )
            .footer(h_flex().justify_end().child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel"))))
    });
}

/// Moves a thread to a linked machine, after picking which: its
/// conversation, unpushed commits, uncommitted edits and new files go too.
pub fn continue_elsewhere(app: Entity<AppState>, thread: &Thread, window: &mut Window, cx: &mut App) {
    let id = thread.id;
    let title = format!("Continue “{}” on another machine", crate::thread::display_title(thread));
    let task = app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Linked), cx));
    window
        .spawn(cx, async move |cx| {
            let machines = match task.await {
                Ok(Reply::Host(HostReply::Linked(list))) => list,
                Ok(_) => Vec::new(),
                Err(e) => {
                    let _ = cx.update(|window, cx| {
                        use gpui_kit::component::WindowExt as _;
                        window.push_notification(crate::notify::error(e).title("Couldn’t list your other machines"), cx)
                    });
                    return;
                }
            };
            let _ = cx.update(|window, cx| {
                crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
                    let theme = cx.theme().clone();
                    let mut list = v_flex().gap_0p5();
                    if machines.is_empty() {
                        list = list.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("No machine is linked yet. Link one in Settings › Hosts › Linked machines."),
                        );
                    }
                    for (ix, m) in machines.iter().enumerate() {
                        let (app, name) = (app.clone(), m.name.clone());
                        list = list.child(
                            Button::new(("continue-on", ix))
                                .ghost()
                                .w_full()
                                .justify_start()
                                .accessibility_label(m.name.clone())
                                .child(
                                    v_flex()
                                        .items_start()
                                        .child(div().text_sm().child(m.name.clone()))
                                        .child(div().text_xs().text_color(theme.muted_foreground).child(orbit_net::noise::split_key(&m.address).0.to_owned())),
                                )
                                .on_click(move |_, window, cx| {
                                    use gpui_kit::component::WindowExt as _;
                                    let command = Command::Host(HostCommand::ContinueElsewhere { thread: id, machine: name.clone() });
                                    app.update(cx, |app, cx| app.run(command, window, cx));
                                    window.push_notification(format!("Moving the thread to {name}…"), cx);
                                    window.close_dialog(cx);
                                }),
                        );
                    }
                    dialog
                        .title(title.clone())
                        .w(px(460.))
                        .child(
                            v_flex()
                                .gap_3()
                                .child(div().text_sm().text_color(theme.muted_foreground).child(
                                    "The conversation, unpushed commits, uncommitted edits and new files go to the machine you pick, \
                                     on a worktree of the same repository there. This thread then settles with a note saying where it went.",
                                ))
                                .child(list),
                        )
                        .footer(h_flex().justify_end().child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel"))))
                });
            });
        })
        .detach();
}

/// Brings what a fork did back into the thread it was forked from.
pub fn merge_back(app: &Entity<AppState>, fork: ThreadId, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Threads(ThreadsCommand::MergeBack { fork }), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = handle.update(cx, |_, window, cx| {
            use gpui_kit::component::WindowExt as _;
            match result {
                Ok(Reply::Thread(parent)) => {
                    window.dispatch_action(Box::new(crate::actions::OpenThread { thread: parent.0 }), cx);
                }
                Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t merge back"), cx),
                Ok(_) => {}
            }
        });
    })
    .detach();
}

/// Forks the thread at its newest finished point.
pub fn fork(app: &Entity<AppState>, thread: ThreadId, strategy: ForkStrategy, window: &mut Window, cx: &mut App) {
    let command = Command::Threads(ThreadsCommand::Fork { thread, at: None, strategy });
    let task = app.update(cx, |app, cx| app.call(command, cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = handle.update(cx, |_, window, cx| {
            use gpui_kit::component::WindowExt as _;
            match result {
                Ok(Reply::Thread(fork)) => window.dispatch_action(Box::new(crate::actions::OpenThread { thread: fork.0 }), cx),
                Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t fork"), cx),
                Ok(_) => {}
            }
        });
    })
    .detach();
}

/// The pinned threads in the order the sidebar lists them: as arranged,
/// then the ones never arranged, newest first.
pub fn pinned_order(state: &orbit_net::state::ClientState) -> Vec<ThreadId> {
    let mut pinned: Vec<&Thread> =
        state.threads.values().filter(|t| t.pinned && !t.archived && !t.side && t.settled_ms.is_none()).collect();
    let rank = |t: &Thread| state.threads_state.rank(ThreadList::Pinned, t.id).unwrap_or(usize::MAX);
    pinned.sort_by_key(|t| (rank(t), std::cmp::Reverse(t.created_ms), t.id));
    pinned.into_iter().map(|t| t.id).collect()
}

/// Moves a pinned thread `by` places (-1 up, 1 down) in the pinned list.
pub fn move_pinned(app: &Entity<AppState>, id: ThreadId, by: isize, window: &mut Window, cx: &mut App) {
    let mut order = pinned_order(app.read(cx).state());
    let Some(at) = order.iter().position(|t| *t == id) else { return };
    let to = at as isize + by;
    if to < 0 || to as usize >= order.len() {
        return;
    }
    order.swap(at, to as usize);
    let command = Command::Threads(ThreadsCommand::Reorder { list: ThreadList::Pinned, order });
    app.update(cx, |app, cx| app.run(command, window, cx));
}

/// Edits a thread's tags: a comma-separated list.
pub fn edit_tags(app: Entity<AppState>, thread: &Thread, window: &mut Window, cx: &mut App) {
    let id = thread.id;
    let current = app.read(cx).state().threads_state.tags(id).join(", ");
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("later, waiting-on-review").default_value(current));
    let focus = input.clone();
    window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
    let title = format!("Tags for “{}”", crate::thread::display_title(thread));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (input, app) = (input.clone(), app.clone());
        let hidden = app.read(cx).state().threads_state.prefs.hidden_tags.join(", ");
        let hint = if hidden.is_empty() {
            "Separate tags with commas. Settings › Threads can hide tagged threads.".to_owned()
        } else {
            format!("Separate tags with commas. Threads tagged {hidden} are hidden from the sidebar and don’t notify.")
        };
        dialog
            .title(title.clone())
            .w(px(420.))
            .child(
                v_flex()
                    .gap_2()
                    .child(Input::new(&input))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(hint)),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("save-tags").primary().label("Save"))),
            )
            .on_ok(move |_, window, cx| {
                let tags: Vec<String> = input.read(cx).value().split(',').map(|t| t.to_owned()).collect();
                let command = Command::Threads(ThreadsCommand::SetTags { thread: id, tags });
                app.update(cx, |app, cx| app.run(command, window, cx));
                true
            })
    });
}

/// A full path as typed, `~` being the home folder.
fn expand_home(path: &str) -> String {
    let path = path.trim();
    match (path.strip_prefix("~/").or(if path == "~" { Some("") } else { None }), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest).display().to_string(),
        _ => path.to_owned(),
    }
}

/// Moves a thread without a project out of its scratch folder into a new
/// folder of the user's choosing, which becomes a project.
pub fn turn_into_project(app: Entity<AppState>, thread: &Thread, window: &mut Window, cx: &mut App) {
    let id = thread.id;
    let slug: String = crate::thread::display_title(thread)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(4)
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join("-");
    let suggested = format!("~/{}", if slug.is_empty() { "new-project".to_owned() } else { slug });
    let input = cx.new(|cx| InputState::new(window, cx).default_value(suggested));
    let focus = input.clone();
    window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (input, app) = (input.clone(), app.clone());
        dialog
            .title("Turn into project")
            .w(px(460.))
            .child(
                v_flex()
                    .gap_2()
                    .child(Input::new(&input))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(
                        "The thread’s scratch folder moves here, a new folder, and is added as a project. Its side chats come along.",
                    )),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("turn-into-project").primary().label("Move"))),
            )
            .on_ok(move |_, window, cx| {
                let folder = expand_home(&input.read(cx).value());
                if folder.is_empty() {
                    return false;
                }
                let command = Command::Threads(ThreadsCommand::TurnIntoProject { thread: id, folder });
                app.update(cx, |app, cx| app.run(command, window, cx));
                true
            })
    });
}

/// A menu item's command.
type MenuAction = Box<dyn Fn(&mut Window, &mut App)>;

/// Builds the thread's menu into `menu`.
pub fn build(menu: PopupMenu, app: &Entity<AppState>, thread: &Thread, project_path: Option<String>, cx: &App) -> PopupMenu {
    let id = thread.id;
    let t = thread.clone();
    let state = app.read(cx).state();
    // A read-only connection reads and triages only (settle, snooze, wake,
    // mark read): what would change the thread otherwise is disabled.
    let read_only = app.read(cx).read_only();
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
        .when(read_only, |menu| menu.label("Read only on this host: settle, snooze and wake only"))
        .item(
            PopupMenuItem::new(t!("thread_menu.open_beside"))
                .icon(Lucide::Columns2)
                .on_click(move |_, window, cx| {
                    window.dispatch_action(Box::new(crate::actions::OpenThreadBeside { thread: beside }), cx)
                }),
        )
        .separator();
    // "New thread in this worktree", "New thread on {branch}".
    for (label, same_worktree) in crate::project::picker::new_thread_commands(thread) {
        let action = crate::project::picker::NewThreadFrom { thread: id.0, same_worktree };
        menu = menu.item(PopupMenuItem::new(label).icon(Lucide::MessageSquarePlus).disabled(read_only).on_click(move |_, window, cx| {
            window.dispatch_action(Box::new(action.clone()), cx)
        }));
    }
    // Its side chat, when it has one.
    if state.threads.values().any(|s| s.side && s.parent == Some(id)) {
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.show_side_chat"))
                .icon(Lucide::MessagesSquare)
                .on_click(move |_, _, cx| crate::thread::side::show(id, cx)),
        );
    }
    let a = app.clone();
    menu = menu.item(
        item(
            "Rename…",
            Lucide::Pencil,
            Box::new({
                let t = t.clone();
                move |window, cx| rename(a.clone(), &t, window, cx)
            }),
        )
        .disabled(read_only),
    );
    if thread.turns > 0 {
        let a = app.clone();
        menu = menu.item(item(t!("thread_menu.regenerate_title"), Lucide::Sparkles, Box::new(move |window, cx| regenerate_title(&a, id, window, cx))).disabled(read_only));
    }
    menu = if thread.pinned {
        menu.item(item(t!("thread_menu.unpin"), Lucide::PinOff, undoable("Unpinned", ThreadPatch { pinned: Some(false), ..Default::default() })).disabled(read_only))
    } else {
        let a = app.clone();
        menu.item(item(
            "Pin",
            Lucide::Pin,
            Box::new(move |window, cx| patch(&a, id, ThreadPatch { pinned: Some(true), ..Default::default() }, window, cx)),
        ).disabled(read_only))
    };
    if thread.pinned {
        let order = pinned_order(state);
        let at = order.iter().position(|t| *t == id);
        if let Some(at) = at
            && order.len() > 1
        {
            let (a, b) = (app.clone(), app.clone());
            menu = menu
                .item(
                    PopupMenuItem::new(t!("thread_menu.move_up"))
                        .disabled(at == 0 || read_only)
                        .on_click(move |_, window, cx| move_pinned(&a, id, -1, window, cx)),
                )
                .item(
                    PopupMenuItem::new(t!("thread_menu.move_down"))
                        .disabled(at + 1 == order.len() || read_only)
                        .on_click(move |_, window, cx| move_pinned(&b, id, 1, window, cx)),
                );
        }
    }
    menu = if thread.settled_ms.is_some() {
        let a = app.clone();
        menu.item(item(
            "Bring back",
            Lucide::ListChecks,
            Box::new(move |window, cx| patch(&a, id, ThreadPatch { settled: Some(false), ..Default::default() }, window, cx)),
        ))
    } else {
        menu.item(item(t!("thread_menu.settle"), Lucide::ListChecks, undoable("Settled", ThreadPatch { settled: Some(true), ..Default::default() })))
    };
    if thread.settled_ms.is_none() && !thread.side {
        let never = state.threads_state.meta(id).is_some_and(|m| m.auto_settle == AutoSettle::Never);
        let a = app.clone();
        menu = menu.item(PopupMenuItem::new(t!("thread_menu.never_settle_by_itself")).checked(never).disabled(read_only).on_click(move |_, window, cx| {
            let auto_settle = if never { AutoSettle::FollowSettings } else { AutoSettle::Never };
            let command = Command::Threads(ThreadsCommand::SetAutoSettle { thread: id, auto_settle });
            a.update(cx, |app, cx| app.run(command, window, cx));
        }));
    }
    if thread.snoozed_until.is_some() {
        let a = app.clone();
        menu = menu.item(item(
            t!("thread_menu.wake_now"),
            Lucide::Clock,
            Box::new(move |window, cx| patch(&a, id, ThreadPatch { snooze_until: Some(None), ..Default::default() }, window, cx)),
        ));
    }
    menu = menu.label("Snooze");
    for (label, until) in snooze_presets(&state.threads_state.prefs.snooze_presets) {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| snooze(&a, std::slice::from_ref(&t), until, window, cx)));
    }
    if let ThreadStatus::RateLimited { resets_ms } = thread.status
        && resets_ms > 0
    {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.until_the_quota_resets"))
                .on_click(move |_, window, cx| snooze(&a, std::slice::from_ref(&t), resets_ms, window, cx)),
        );
    }
    {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.until_woken"))
                .on_click(move |_, window, cx| snooze(&a, std::slice::from_ref(&t), SNOOZE_INDEFINITELY, window, cx)),
        );
    }
    {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(PopupMenuItem::new(t!("thread_menu.custom")).on_click(move |_, window, cx| custom_snooze(a.clone(), vec![t.clone()], window, cx)));
    }
    menu = menu.separator();
    if !thread.unread && thread.turns > 0 && !thread.status.is_busy() {
        let a = app.clone();
        menu = menu.item(PopupMenuItem::new(t!("thread_menu.mark_unread")).icon(Lucide::Mail).on_click(move |_, window, cx| {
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
    {
        let (a, t) = (app.clone(), t.clone());
        let tags = state.threads_state.tags(id);
        let label = if tags.is_empty() { "Tags…".to_owned() } else { format!("Tags: {}…", tags.join(", ")) };
        menu = menu.item(PopupMenuItem::new(label).icon(Lucide::ListTodo).disabled(read_only).on_click(move |_, window, cx| edit_tags(a.clone(), &t, window, cx)));
    }
    if let Some(project) = thread.project {
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.project_settings"))
                .icon(gpui_kit::component::IconName::Settings2)
                .on_click(move |_, window, cx| crate::project::settings::open(Some(project), window, cx)),
        );
    }
    if !thread.side && !thread.archived && !thread.status.is_busy() && !state.projects.is_empty() {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.move_to_project"))
                .icon(Lucide::FolderInput)
                .on_click(move |_, window, cx| move_to_project(a.clone(), &t, window, cx)),
        );
    }
    let labs = crate::settings::get(cx).labs.clone();
    if !thread.side && !thread.archived && labs.guest_sharing {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.share_with_a_guest"))
                .icon(Lucide::Share2)
                .on_click(move |_, window, cx| crate::hosts::guests::share_dialog(a.clone(), &t, window, cx)),
        );
    }
    if !thread.side && !thread.archived && !thread.status.is_busy() && thread.project.is_some() && labs.linked_environments {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.continue_on_another_machine"))
                .icon(Lucide::Laptop)
                .on_click(move |_, window, cx| continue_elsewhere(a.clone(), &t, window, cx)),
        );
    }
    if !thread.side && thread.turns > 0 {
        let a = app.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.fork"))
                .icon(Lucide::GitFork)
                .on_click(move |_, window, cx| fork(&a, id, ForkStrategy::Auto, window, cx)),
        );
        let a = app.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.fork_with_a_summary"))
                .on_click(move |_, window, cx| fork(&a, id, ForkStrategy::Handoff, window, cx)),
        );
    }
    if let Some(parent) = thread.parent.filter(|_| !thread.side).and_then(|p| state.threads.get(&p)) {
        let a = app.clone();
        let label = format!("Merge back into “{}”", crate::thread::display_title(parent));
        menu = menu.item(PopupMenuItem::new(label).icon(Lucide::GitMerge).on_click(move |_, window, cx| merge_back(&a, id, window, cx)));
    }
    if thread.project.is_none() && !thread.side && !thread.archived {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(
            PopupMenuItem::new(t!("thread_menu.turn_into_project"))
                .icon(Lucide::FolderPlus)
                .disabled(read_only)
                .on_click(move |_, window, cx| turn_into_project(a.clone(), &t, window, cx)),
        );
    }
    // Copy reference (its shortcut) copies the pull request's address when
    // there is one; the thread's own link is always there too.
    let link_text = thread_link(id);
    match pull_request_url(thread).map(str::to_owned) {
        Some(url) => {
            menu = menu
                .item(PopupMenuItem::new(t!("thread_menu.copy_pull_request_link")).icon(Lucide::Link).action(Box::new(crate::actions::CopyThreadReference)).on_click(
                    move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(url.clone())),
                ))
                .item(PopupMenuItem::new(t!("thread_menu.copy_thread_link")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(link_text.clone()))));
        }
        None => {
            menu = menu.item(PopupMenuItem::new(t!("thread_menu.copy_thread_link")).icon(Lucide::Link).action(Box::new(crate::actions::CopyThreadReference)).on_click(
                move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(link_text.clone())),
            ));
        }
    }
    let id_text = id.to_string();
    menu = menu.item(PopupMenuItem::new(t!("thread_menu.copy_thread_id")).icon(gpui_kit::component::IconName::Copy).on_click(
        move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(id_text.clone())),
    ));
    if let Some(path) = thread.workspace.worktree.clone().or(project_path) {
        menu = menu.item(PopupMenuItem::new(t!("thread_menu.copy_path")).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))
        }));
    }
    if let Some(branch) = thread.workspace.branch.clone() {
        menu = menu.item(PopupMenuItem::new(t!("thread_menu.copy_branch")).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(branch.clone()))
        }));
    }
    let has_draft = state.drafts.get(&DraftTarget::Thread(id)).is_some_and(|d| !d.text.trim().is_empty() || !d.attachments.is_empty());
    if has_draft {
        let (a, t) = (app.clone(), t.clone());
        menu = menu.item(PopupMenuItem::new(t!("thread_menu.discard_draft")).disabled(read_only).on_click(move |_, window, cx| discard_draft(&a, &t, window, cx)));
    }
    menu = menu.separator();
    menu = if thread.archived {
        let a = app.clone();
        menu.item(item(
            "Unarchive",
            Lucide::Archive,
            Box::new(move |window, cx| patch(&a, id, ThreadPatch { archived: Some(false), ..Default::default() }, window, cx)),
        ).disabled(read_only))
    } else {
        let (a, t) = (app.clone(), t.clone());
        let label = if state.threads_state.prefs.confirm_archive { "Archive…" } else { "Archive" };
        menu.item(item(label, Lucide::Archive, Box::new(move |window, cx| archive(&a, vec![t.clone()], window, cx))).disabled(read_only))
    };
    let a = app.clone();
    // The ellipsis promises a confirmation; without one, Delete acts at once.
    let label = if crate::settings::get(cx).general.confirm_delete { "Delete…" } else { "Delete" };
    menu.item(item(label, Lucide::Trash, Box::new(move |window, cx| confirm_delete(a.clone(), &t, window, cx))).disabled(read_only))
}

#[cfg(test)]
mod tests {
    use super::{duration_label, parse_duration, parse_preset, preset_label, resolve_preset};
    use chrono::{Duration, TimeZone as _, Utc};
    use orbit_proto::SnoozePreset;

    #[test]
    fn presets_resolve_in_local_time_and_past_ones_are_hidden() {
        // Wednesday 2026-12-02, 17:45.
        let now = Utc.with_ymd_and_hms(2026, 12, 2, 17, 45, 0).unwrap();
        let ms = |d, h, m| Utc.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap().timestamp_millis() as u64;
        assert_eq!(resolve_preset(&SnoozePreset::For { minutes: 60 }, now), Some(ms(2, 18, 45)));
        assert_eq!(resolve_preset(&SnoozePreset::At { days: 0, hour: 18, minute: 0 }, now), None, "too close to now");
        assert_eq!(resolve_preset(&SnoozePreset::At { days: 0, hour: 9, minute: 0 }, now), None, "already past");
        assert_eq!(resolve_preset(&SnoozePreset::At { days: 1, hour: 9, minute: 0 }, now), Some(ms(3, 9, 0)));
        assert_eq!(resolve_preset(&SnoozePreset::Weekday { weekday: 0, hour: 9, minute: 0 }, now), Some(ms(7, 9, 0)));
        // The same weekday as today means next week.
        assert_eq!(resolve_preset(&SnoozePreset::Weekday { weekday: 2, hour: 20, minute: 0 }, now), Some(ms(9, 20, 0)));
    }

    #[test]
    fn presets_are_typed_and_named_plainly() {
        assert_eq!(parse_preset("2h"), Some(SnoozePreset::For { minutes: 120 }));
        assert_eq!(parse_preset("18:30"), Some(SnoozePreset::At { days: 0, hour: 18, minute: 30 }));
        assert_eq!(parse_preset("Tomorrow 8:15"), Some(SnoozePreset::At { days: 1, hour: 8, minute: 15 }));
        assert_eq!(parse_preset("tomorrow"), Some(SnoozePreset::At { days: 1, hour: 9, minute: 0 }));
        assert_eq!(parse_preset("fri 16:00"), Some(SnoozePreset::Weekday { weekday: 4, hour: 16, minute: 0 }));
        for bad in ["", "soon", "25:00", "mo 9", "tomorrow at noon"] {
            assert_eq!(parse_preset(bad), None, "{bad}");
        }
        let labels: Vec<String> = SnoozePreset::defaults().iter().map(preset_label).collect();
        assert_eq!(
            labels,
            ["For 1 hour", "For 3 hours", "Until this evening", "Until tomorrow morning", "Until Monday morning"]
        );
        assert_eq!(preset_label(&SnoozePreset::For { minutes: 2 * 24 * 60 }), "For 2 days");
        assert_eq!(preset_label(&SnoozePreset::Weekday { weekday: 4, hour: 16, minute: 30 }), "Until Friday at 16:30");
    }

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
