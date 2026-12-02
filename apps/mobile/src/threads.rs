//! The Threads tab: the host's threads by section (needs you, working,
//! pinned, active, snoozed, settled), with search, filters by state and
//! project, unread state, and actions (pin, settle, snooze, archive, mark
//! read) behind a long press or the row's "More", each with Undo.
//!
//! Rows are keyed by thread id, so a diff that changes one thread updates
//! that row alone.

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::{ThreadAction, ThreadGlyph, ThreadRow, ThreadSection};

use crate::store::{Route, Store};
use crate::ui::{caption, text_button};

/// Which threads show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    NeedsYou,
    Unread,
}

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::NeedsYou => "Needs you",
            Filter::Unread => "Unread",
        }
    }
}

pub fn section_label(section: ThreadSection) -> &'static str {
    match section {
        ThreadSection::NeedsYou => "Needs you",
        ThreadSection::Working => "Working",
        ThreadSection::Pinned => "Pinned",
        ThreadSection::Active => "Active",
        ThreadSection::Snoozed => "Snoozed",
        ThreadSection::Settled => "Settled",
    }
}

/// One line of the list: a section heading or a thread.
#[derive(Debug, Clone, PartialEq)]
enum Line {
    Heading(ThreadSection, usize),
    Thread(ThreadRow),
}

/// The rows that pass `query`, `filter` and `project`, with a heading
/// before each section (and its count).
fn lines(rows: &[ThreadRow], query: &str, filter: Filter, project: Option<u64>) -> Vec<Line> {
    let query = query.trim().to_lowercase();
    let shown: Vec<&ThreadRow> = rows
        .iter()
        .filter(|r| query.is_empty() || r.title.to_lowercase().contains(&query) || r.status_label.to_lowercase().contains(&query))
        .filter(|r| match filter {
            Filter::All => true,
            Filter::NeedsYou => r.section == ThreadSection::NeedsYou,
            Filter::Unread => r.unread,
        })
        .filter(|r| project.is_none() || r.project == project)
        .collect();
    let mut out = Vec::new();
    let mut current = None;
    for row in &shown {
        if current != Some(row.section) {
            current = Some(row.section);
            let count = shown.iter().filter(|r| r.section == row.section).count();
            out.push(Line::Heading(row.section, count));
        }
        out.push(Line::Thread((*row).clone()));
    }
    out
}

fn glyph_color(glyph: ThreadGlyph) -> Hsla {
    match glyph {
        ThreadGlyph::Permission | ThreadGlyph::NeedsYou => rgb(0xd97706).into(),
        ThreadGlyph::Failed => rgb(0xdc2626).into(),
        ThreadGlyph::RateLimited => rgb(0xa855f7).into(),
        ThreadGlyph::Working | ThreadGlyph::SettingUp | ThreadGlyph::Quiet | ThreadGlyph::Unverified => rgb(0x2563eb).into(),
        ThreadGlyph::DoneUnread => rgb(0x16a34a).into(),
        ThreadGlyph::Idle => rgb(0x9ca3af).into(),
    }
}

/// The Threads tab.
pub fn threads_view() -> impl IntoElement {
    let store = Store::get();
    let query = signal(String::new());
    let filter = signal(Filter::All);
    let project = signal(None::<u64>);
    let shown = computed(move || {
        store.threads.with(|rows| lines(rows, &query.get(), filter.get(), project.get()))
    });
    view()
        .flex_1()
        .child(
            view()
                .px_4()
                .pt_3()
                .gap_2()
                .child(
                    nsh_base::input()
                        .test_id("thread-search")
                        .label("Search threads")
                        .placeholder("Search threads")
                        .value(move || query.get())
                        .on_change(move |t: &str| query.set(t.to_owned()))
                        .px_3()
                        .py(px(9.0))
                        .rounded(move || theme().radius)
                        .bg(move || theme().muted)
                        .text_color(move || theme().foreground),
                )
                .child(
                    scroll().horizontal().child(
                        view()
                            .flex_row()
                            .gap_2()
                            .child([Filter::All, Filter::NeedsYou, Filter::Unread].map(move |f| {
                                chip(f.label().into(), move || filter.get() == f, move || filter.set(f))
                            }))
                            .child(each(
                                move || store.projects.get(),
                                |p| p.id,
                                move |p, _| {
                                    let id = p.with_untracked(|p| p.id);
                                    chip(
                                        p.with_untracked(|p| SharedString::from(p.name.clone())),
                                        move || project.get() == Some(id),
                                        move || project.update(|current| *current = if *current == Some(id) { None } else { Some(id) }),
                                    )
                                },
                            )),
                    ),
                ),
        )
        .child(when(move || store.from_cache.get(), move || caption("Showing what this phone saved; connecting…").px_4().pt_2()))
        .child(
            virtual_list(move || shown.with(Vec::len), move |at| {
                let line = computed(move || shown.with(|l| l.get(at.index()).cloned()));
                dynamic(move || match line.get() {
                    Some(Line::Heading(section, count)) => heading(section, count).into_element(),
                    Some(Line::Thread(row)) => thread_row(row).into_element(),
                    None => view().into_element(),
                })
            })
            .keys(move || {
                shown.with(|l| {
                    l.iter()
                        .map(|line| match line {
                            Line::Heading(s, _) => format!("h{s:?}"),
                            Line::Thread(r) => format!("t{}", r.id),
                        })
                        .collect::<Vec<_>>()
                })
            })
            .empty(view().p_6().items_center().child(caption(move || {
                if store.threads.with(Vec::is_empty) { "No threads on this computer yet." } else { "No threads match." }
            })))
            .flex_1(),
        )
}

fn chip(label: SharedString, selected: impl Fn() -> bool + Copy + 'static, press: impl Fn() + 'static) -> impl IntoElement {
    text(label.clone())
        .role(AccessibilityRole::Button)
        .label(label)
        .px_3()
        .py(px(6.0))
        .rounded_full()
        .text_size(px(14.0))
        .bg(move || if selected() { theme().primary } else { theme().secondary })
        .text_color(move || if selected() { theme().primary_foreground } else { theme().secondary_foreground })
        .active(|s| s.opacity(0.7))
        .on_press(press)
}

fn heading(section: ThreadSection, count: usize) -> impl IntoElement {
    text(format!("{} · {count}", section_label(section)))
        .role(AccessibilityRole::Header)
        .px_4()
        .pt_4()
        .pb_1()
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().muted_foreground)
}

/// The actions a thread offers, with the words of their Undo.
fn actions(row: &ThreadRow) -> Vec<(&'static str, ThreadAction, String)> {
    let title = &row.title;
    let mut out = Vec::new();
    if row.pinned {
        out.push(("Unpin", ThreadAction::Unpin, format!("Unpinned “{title}”")));
    } else {
        out.push(("Pin", ThreadAction::Pin, format!("Pinned “{title}”")));
    }
    if row.section == ThreadSection::Settled {
        out.push(("Wake", ThreadAction::Unsettle, format!("Woke “{title}”")));
    } else {
        out.push(("Settle", ThreadAction::Settle, format!("Settled “{title}”")));
    }
    if row.snoozed_until.is_some() {
        out.push(("Unsnooze", ThreadAction::Unsnooze, format!("Woke “{title}”")));
    } else {
        let until_ms = orbit_proto_now_ms() + 60 * 60 * 1000;
        out.push(("Snooze 1 h", ThreadAction::Snooze { until_ms }, format!("Snoozed “{title}” for an hour")));
    }
    out.push(("Archive", ThreadAction::Archive, format!("Archived “{title}”")));
    if row.unread {
        out.push(("Mark read", ThreadAction::MarkRead, format!("Marked “{title}” read")));
    } else {
        out.push(("Mark unread", ThreadAction::MarkUnread, format!("Marked “{title}” unread")));
    }
    out
}

fn orbit_proto_now_ms() -> u64 {
    nsh_core::time::unix_ms() as u64
}

fn thread_row(row: ThreadRow) -> impl IntoElement {
    let store = Store::get();
    let open = signal(false);
    let id = row.id;
    let title = row.title.clone();
    let more_label = format!("More for {title}");
    let status = if row.pending > 0 {
        format!("{} · {} waiting", row.status_label, row.pending)
    } else if row.queued > 0 {
        format!("{} · {} queued", row.status_label, row.queued)
    } else {
        row.status_label.clone()
    };
    let unread = row.unread;
    let status = move || {
        if store.outbox.with(|o| crate::offline::thread_waits(o, id)) { format!("{status} · waiting to send") } else { status.clone() }
    };
    let glyph = glyph_color(row.glyph);
    let row_actions = actions(&row);
    // VoiceOver's and TalkBack's actions on the row: the same as its More.
    let spoken_actions: Vec<nsh_core::AccessibilityActionDef> = row_actions
        .iter()
        .map(|(label, _, _)| nsh_core::AccessibilityActionDef { name: (*label).into(), label: Some((*label).into()) })
        .collect();
    let by_name = row_actions.clone();
    let description = {
        let status = status.clone();
        move || if unread { format!("{}, unread", status()) } else { status() }
    };
    view()
        .test_id("thread-row")
        .child(
            view()
                .role(AccessibilityRole::Button)
                .label(title.clone())
                .accessibility_description(description)
                .accessibility_actions(spoken_actions)
                .on_accessibility_action(move |name: &str| {
                    if let Some((_, action, undo_label)) = by_name.iter().find(|(label, _, _)| *label == name) {
                        store.act(id, *action, undo_label.clone());
                    }
                })
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .py_3()
                .bg(move || if store.selected.get() == Some(id) { theme().accent } else { theme().background })
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.bg(move || theme().accent))
                .on_press(move || store.push(Route::Thread(id)))
                .on_long_press(move |_: &PressEvent| open.update(|o| *o = !*o))
                .child(view().w(px(10.0)).h(px(10.0)).rounded_full().bg(glyph))
                .child(
                    view()
                        .flex_1()
                        .gap(px(2.0))
                        .child(
                            text(title)
                                .number_of_lines(1)
                                .text_size(px(16.0))
                                .font_weight(if unread { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                .text_color(move || theme().foreground),
                        )
                        .child(caption(status).number_of_lines(1)),
                )
                .child(unread.then(|| view().w(px(8.0)).h(px(8.0)).rounded_full().bg(move || theme().primary).label("Unread")))
                // Named for its thread: the More tab is "More" too.
                .child(text_button("More", move || open.update(|o| *o = !*o)).label(more_label)),
        )
        .child(when(move || open.get(), move || {
            let row_actions = row_actions.clone();
            view()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .px_4()
                .pb_2()
                .child(
                    row_actions
                        .into_iter()
                        .map(move |(label, action, undo_label)| {
                            text_button(label, move || {
                                open.set(false);
                                store.act(id, action, undo_label.clone());
                            })
                        })
                        .collect::<Vec<_>>(),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, section: ThreadSection, title: &str, unread: bool, project: Option<u64>) -> ThreadRow {
        ThreadRow {
            id,
            project,
            title: title.into(),
            section,
            glyph: ThreadGlyph::Idle,
            status_label: "Idle".into(),
            unread,
            pinned: false,
            pending: 0,
            queued: 0,
            updated_ms: 0,
            parent: None,
            snoozed_until: None,
        }
    }

    #[test]
    fn sections_get_headings_and_filters_narrow_the_rows() {
        let rows = vec![
            row(1, ThreadSection::NeedsYou, "Approve deploy", false, Some(7)),
            row(2, ThreadSection::Active, "Fix parser", true, Some(8)),
            row(3, ThreadSection::Active, "Write docs", false, Some(7)),
        ];
        let all = lines(&rows, "", Filter::All, None);
        assert_eq!(all.len(), 5);
        assert_eq!(all[0], Line::Heading(ThreadSection::NeedsYou, 1));
        assert_eq!(all[2], Line::Heading(ThreadSection::Active, 2));
        assert_eq!(lines(&rows, "", Filter::Unread, None).len(), 2);
        assert_eq!(lines(&rows, "docs", Filter::All, None).len(), 2);
        assert_eq!(lines(&rows, "", Filter::All, Some(7)).len(), 4);
        assert!(lines(&rows, "nothing", Filter::All, None).is_empty());
    }

    #[test]
    fn actions_offer_the_opposite_of_the_threads_state() {
        let mut r = row(1, ThreadSection::Settled, "T", true, None);
        r.pinned = true;
        let labels: Vec<&str> = actions(&r).iter().map(|a| a.0).collect();
        assert_eq!(labels, vec!["Unpin", "Wake", "Snooze 1 h", "Archive", "Mark read"]);
    }
}
