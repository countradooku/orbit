//! A thread's timeline: a virtualized list (only the rows near the screen
//! exist) of the rows the core sent, keyed by their stable ids, so a row
//! that streams updates that cell alone. Messages and plans are Markdown
//! (NSH's `TextView`: parsed in Rust, code highlighted, math), tool rows
//! show their command, output and exit code, reasoning is folded,
//! subagents are cards, requests are answered inline, and a retry folds
//! the attempts it replaced under one line with their reason.

use nsh_base::{text_view, theme};
use nsh_core::prelude::*;
use orbit_mobile::{RowKind, RowStatus, TimelineRow};

use crate::request::request_card;
use crate::store::Store;
use crate::ui::{caption, card, text_button};

/// Whether `row` shows, given the attempts the user unfolded. A
/// superseded attempt's rows show only when its fold is open; its first
/// row (which carries the fold's line) always shows.
pub fn row_visible(row: &TimelineRow, unfolded: &[(u32, u32)]) -> bool {
    if row.hidden {
        return false;
    }
    row.attempt == 0 || !row.fold.is_empty() || unfolded.contains(&(row.turn, row.attempt))
}

/// The thread page's content.
pub fn thread_view(thread: u64) -> impl IntoElement {
    let store = Store::get();
    let unfolded = signal(Vec::<(u32, u32)>::new());
    let rows = store.timeline;
    let count = move || rows.with(|t| if t.thread == Some(thread) { t.rows.len() } else { 0 });
    view()
        .flex_1()
        .child(when(move || rows.with(|t| t.from_cache), move || caption("Saved on this phone; connecting…").px_4().pt_2()))
        .child(
            virtual_list(count, move |at| {
                let row = computed(move || rows.with(|t| t.rows.get(at.index()).cloned()));
                dynamic(move || {
                    let Some(row) = row.get() else { return view().into_element() };
                    let visible = unfolded.with(|u| row_visible(&row, u));
                    if !visible {
                        return view().into_element();
                    }
                    timeline_row(row, unfolded).into_element()
                })
            })
            .keys(move || rows.with(|t| t.rows.iter().map(|r| r.id).collect::<Vec<_>>()))
            .header(when(move || rows.with(|t| t.has_earlier), move || {
                view().items_center().py_2().child(text_button("Load earlier turns", move || {
                    if let Some(core) = store.core() {
                        core.load_earlier(thread);
                    }
                }))
            }))
            .empty(view().p_6().items_center().child(caption("Loading the thread…")))
            .initial_scroll_at_end()
            .test_id("timeline")
            .flex_1(),
        )
}

fn body(markdown: String) -> impl IntoElement {
    text_view().markdown(markdown).text_size(px(15.0)).text_color(move || theme().foreground)
}

fn mono(content: String, lines: u32) -> Text {
    text(content)
        .number_of_lines(lines)
        .font_family(move || theme().font_mono.clone().unwrap_or_else(|| SharedString::from("monospace")))
        .text_size(px(13.0))
        .text_color(move || theme().foreground)
}

fn timeline_row(row: TimelineRow, unfolded: Signal<Vec<(u32, u32)>>) -> impl IntoElement {
    let fold = (!row.fold.is_empty()).then(|| {
        let key = (row.turn, row.attempt);
        let open = move || unfolded.with(|u| u.contains(&key));
        view()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .pt_2()
            .child(caption(SharedString::from(row.fold.clone())).flex_1())
            .child(
                text(move || if open() { "Hide" } else { "Show" })
                    .role(AccessibilityRole::Button)
                    .px_2()
                    .text_size(px(15.0))
                    .text_color(move || theme().primary)
                    .on_press(move || {
                        unfolded.update(|u| {
                            if let Some(i) = u.iter().position(|k| *k == key) {
                                u.remove(i);
                            } else {
                                u.push(key);
                            }
                        })
                    }),
            )
    });
    let superseded = row.attempt != 0;
    let content = match row.kind {
        RowKind::User => view()
            .self_end()
            .max_w(relative(0.85))
            .px_3()
            .py_2()
            .rounded(px(16.0))
            .bg(move || theme().secondary)
            .child(text(row.text).text_size(px(15.0)).text_color(move || theme().secondary_foreground))
            .into_element(),
        RowKind::Assistant => body(row.text).into_element(),
        RowKind::Reasoning => reasoning(row.text).into_element(),
        RowKind::Tool => tool(row).into_element(),
        RowKind::Subagent => card()
            .child(text(format!("Subagent · {}", row.title)).font_weight(FontWeight::SEMIBOLD).text_color(move || theme().card_foreground))
            .child((!row.detail.is_empty()).then(|| caption(SharedString::from(row.detail.clone()))))
            .child((!row.text.is_empty()).then(|| body(row.text.clone())))
            .into_element(),
        RowKind::Plan => card()
            .child(text("Plan").font_weight(FontWeight::SEMIBOLD).text_color(move || theme().card_foreground))
            .child(body(row.text))
            .into_element(),
        RowKind::Request => match row.request {
            Some(request) => request_card(request).into_element(),
            None => caption(SharedString::from(row.title)).into_element(),
        },
        RowKind::Notice => caption(SharedString::from(if row.text.is_empty() { row.title } else { row.text })).into_element(),
        RowKind::TurnEnd => view()
            .border_t_1()
            .border_color(move || theme().border)
            .pt_2()
            .child(caption(SharedString::from(if row.text.is_empty() { row.title } else { row.text })))
            .into_element(),
        RowKind::Handoff => card().child(caption(SharedString::from(row.title))).child(body(row.text)).into_element(),
    };
    view()
        .child(fold)
        .child(view().px_4().py_2().opacity(if superseded { 0.6_f32 } else { 1.0_f32 }).child(content))
}

fn reasoning(content: String) -> impl IntoElement {
    let open = signal(false);
    view()
        .gap_1()
        .child(view().self_start().child(text_button("Thinking", move || open.update(|o| *o = !*o))))
        .child(when(move || open.get(), move || caption(SharedString::from(content.clone()))))
}

fn tool(row: TimelineRow) -> impl IntoElement {
    let open = signal(false);
    let status = match (row.status, row.exit_code) {
        (RowStatus::Streaming, _) => "Running".to_owned(),
        (_, Some(0)) => "Exit 0".to_owned(),
        (_, Some(code)) => format!("Exit {code}"),
        (RowStatus::Failed, None) => "Failed".to_owned(),
        (RowStatus::Cancelled, None) => "Cancelled".to_owned(),
        _ => String::new(),
    };
    let failed = row.exit_code.is_some_and(|c| c != 0) || row.status == RowStatus::Failed;
    let output = row.text;
    let has_output = !output.is_empty();
    // One element for screen readers: the command, how it ended, and
    // whether its output is shown.
    let spoken = if status.is_empty() { row.title.clone() } else { format!("{}, {status}", row.title) };
    card()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .role(AccessibilityRole::Button)
                .label(spoken)
                .accessibility_state(move || AccessibilityState {
                    expanded: has_output.then(|| open.get()),
                    ..Default::default()
                })
                .on_press(move || open.update(|o| *o = !*o))
                .child(mono(row.title, 2).flex_1())
                .child(text(status).text_size(px(12.0)).text_color(move || if failed { theme().destructive } else { theme().muted_foreground })),
        )
        .child(when(move || open.get() && has_output, move || mono(output.clone(), 40)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(turn: u32, attempt: u32, fold: &str) -> TimelineRow {
        TimelineRow {
            id: 1,
            turn,
            kind: RowKind::Assistant,
            status: RowStatus::Done,
            title: String::new(),
            text: String::new(),
            exit_code: None,
            awaiting: false,
            attempt,
            fold: fold.into(),
            hidden: false,
            detail: String::new(),
            request: None,
        }
    }

    #[test]
    fn retries_fold_the_attempts_they_replaced() {
        assert!(row_visible(&row(1, 0, ""), &[]));
        assert!(row_visible(&row(1, 1, "Attempt 1 failed: timeout"), &[]));
        assert!(!row_visible(&row(1, 1, ""), &[]));
        assert!(row_visible(&row(1, 1, ""), &[(1, 1)]));
        let mut hidden = row(1, 0, "");
        hidden.hidden = true;
        assert!(!row_visible(&hidden, &[]));
    }
}
