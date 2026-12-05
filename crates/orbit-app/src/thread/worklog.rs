//! The work log: thinking, tool calls and their output.
//!
//! * A group of tool calls reads as a sentence ("Read 3 files, ran 2
//!   commands") with the icon of the tool it used most. While it runs it is
//!   one shimmering line naming the current step, so the page does not jump
//!   as steps arrive; it opens on request.
//! * A tool row is a line of row text at least 24px tall. It carries a
//!   chevron only when it has something to open (output, changes); the
//!   chevron turns over 200ms when it opens or closes. Its time shows on
//!   hover. Opened output is capped at about 256px and starts at its end,
//!   following new output while you stay there.
//! * Thinking shows the start of the thought while closed; opened, its body
//!   is capped and follows the live edge.

use std::f32::consts::PI;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use super::find::Part;
use super::rows::{marked, output_peek, toggle};
use crate::assets::Lucide;
use crate::format;
use crate::ui::NamedTooltip as _;

/// How long a chevron takes to turn.
const CHEVRON_TURN: Duration = Duration::from_millis(200);
/// Opened tool output and thinking are capped at about 256px.
const OUTPUT_CAP: Rems = Rems(17.);

pub(crate) fn tool_icon(kind: ToolKind) -> Icon {
    match kind {
        ToolKind::Command => Icon::new(Lucide::Terminal),
        ToolKind::Read => Icon::new(Lucide::FileSearch),
        ToolKind::Edit => Icon::new(Lucide::FilePen),
        ToolKind::Search => Icon::new(Lucide::SearchCode),
        ToolKind::Web => Icon::new(IconName::Globe),
        ToolKind::Task => Icon::new(IconName::Bot),
        ToolKind::Mcp => Icon::new(Lucide::Plug),
        ToolKind::Todo => Icon::new(Lucide::ListTodo),
        ToolKind::Other => Icon::new(Lucide::Wrench),
    }
}

pub(crate) fn spinner(id: impl Into<ElementId>, theme: &gpui_kit::component::Theme) -> AnyElement {
    let icon = Icon::new(IconName::LoaderCircle).xsmall().text_color(theme.muted_foreground);
    crate::ui::SpinningIcon::new(id, icon, Duration::from_millis(900)).into_any_element()
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What a group of tool calls did, as a sentence, and the kind of tool it
/// used most (its icon leads the line).
pub fn summary(kinds: &[ToolKind]) -> (ToolKind, String) {
    let mut counts: Vec<(ToolKind, usize)> = Vec::new();
    for kind in kinds {
        match counts.iter_mut().find(|(k, _)| k == kind) {
            Some((_, n)) => *n += 1,
            None => counts.push((*kind, 1)),
        }
    }
    let main = counts.iter().max_by_key(|(_, n)| *n).map(|(k, _)| *k).unwrap_or(ToolKind::Other);
    let parts: Vec<String> = counts
        .iter()
        .map(|&(kind, n)| match kind {
            ToolKind::Read => format!("read {}", plural(n, "file", "files")),
            ToolKind::Edit => format!("edited {}", plural(n, "file", "files")),
            ToolKind::Command => format!("ran {}", plural(n, "command", "commands")),
            ToolKind::Search => format!("ran {}", plural(n, "search", "searches")),
            ToolKind::Web => format!("fetched {}", plural(n, "page", "pages")),
            ToolKind::Task => format!("started {}", plural(n, "subagent", "subagents")),
            ToolKind::Todo => "updated the plan".to_owned(),
            ToolKind::Mcp | ToolKind::Other => format!("used {}", plural(n, "tool", "tools")),
        })
        .collect();
    let mut sentence = parts.join(", ");
    if let Some(first) = sentence.get(..1) {
        sentence = first.to_uppercase() + &sentence[1..];
    }
    (main, sentence)
}

/// A chevron pointing right, turned a quarter down when `open`; it turns
/// over [`CHEVRON_TURN`] right after the reader toggled it.
pub(crate) fn chevron(this: &ThreadView, key: ItemId, open: bool, cx: &App) -> AnyElement {
    let icon = Icon::new(IconName::ChevronRight).xsmall();
    let recent = this.toggled.get(&key).is_some_and(|at| at.elapsed() < CHEVRON_TURN);
    if !recent {
        return icon.transform(Transformation::rotate(radians(if open { PI / 2. } else { 0. }))).into_any_element();
    }
    let turn = Animation::new(CHEVRON_TURN).with_easing(ease_out_quint());
    crate::ui::animate(
        icon,
        ElementId::Name(format!("chevron-{}-{}", key.0, open as u8).into()),
        turn,
        1.,
        move |icon, t| {
            let quarter = if open { t } else { 1. - t };
            icon.transform(Transformation::rotate(radians(quarter * PI / 2.)))
        },
        cx,
    )
}

/// Keeps a capped box at its end while it is there: new output (or
/// thinking) stays in view, and reading earlier lines is not interrupted.
fn pinned_scroll(this: &ThreadView, key: ItemId, live: bool) -> ScrollHandle {
    let mut handles = this.output_scroll.borrow_mut();
    let fresh = !handles.contains_key(&key);
    let handle = handles.entry(key).or_default().clone();
    let at_end = handle.offset().y <= -handle.max_offset().y + px(2.);
    if fresh || (live && at_end) {
        handle.scroll_to_bottom();
    }
    handle
}

/// A row of tool calls: the group line, and the steps once opened.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_work(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    items: &[ItemId],
    nested: bool,
    calls: &[&Item],
    theme: &gpui_kit::component::Theme,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let live = calls.iter().any(|i| i.status == ItemStatus::Streaming);
    let key = items[0];
    // Inside an opened fold the fold is the header: the steps show
    // directly, without a line of their own.
    let open = nested || this.expanded.contains(&key);
    let failed = calls.iter().filter(|i| i.status == ItemStatus::Failed).count();
    let kinds: Vec<ToolKind> = calls.iter().filter_map(|i| if let ItemBody::Tool(c) = &i.body { Some(c.kind) } else { None }).collect();
    let (main, sentence) = summary(&kinds);
    let current = calls.iter().rev().find(|i| i.status == ItemStatus::Streaming).and_then(|i| match &i.body {
        ItemBody::Tool(c) => Some(c),
        _ => None,
    });
    let header = crate::ui::focusable_row(h_flex().id(("work", key.0)), &crate::ui::row_focus(("work-focus", key.0), window, cx), toggle(weak, key), theme)
        .gap_1p5()
        .min_h_6()
        .px_1()
        // The text stays on the column's edge; the ring and hover reach past it.
        .mx_neg_1()
        .rounded(theme.radius)
        .text_sm()
        .text_color(theme.muted_foreground)
        .cursor_default()
        .hover(|s| s.text_color(theme.foreground))
        .on_click({
            let weak = weak.clone();
            move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| this.toggle_expanded(key, cx));
            }
        })
        .map(|el| match current.filter(|_| live) {
            // One line while it works: the step under way.
            Some(call) => {
                let step: SharedString = if call.title.is_empty() { call.name.clone().into() } else { call.title.clone().into() };
                el.child(tool_icon(call.kind).xsmall())
                    .child(div().min_w_0().truncate().child(ShimmerText::new(step).id(("work-live", key.0))))
                    .child(div().flex_none().child(format!("· {}", plural(calls.len(), "step", "steps"))))
            }
            None => el.child(tool_icon(main).xsmall()).child(div().min_w_0().truncate().child(sentence)),
        })
        .when(failed > 0, |el| el.child(div().flex_none().text_color(theme.danger).child(format!("· {failed} failed"))))
        .child(chevron(this, key, open, cx));
    let mut list = v_flex().gap_0p5().pl_1();
    if open {
        for call in calls {
            list = list.child(render_tool(this, weak, call, theme, window, cx));
        }
    }
    // Images the agent viewed stay in sight, the group open or closed.
    let images = super::viewed::render(this, weak, calls, theme);
    // A closed group still shows its apps: they are part of the answer.
    let apps: Vec<_> = if open {
        Vec::new()
    } else {
        calls
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::Tool(c) => this.mcp_app(&c.call_id),
                _ => None,
            })
            .collect()
    };
    v_flex()
        .pt_2()
        .when(!nested, |el| el.child(header))
        .children(images)
        .when(open, |el| el.child(list))
        .children(apps)
        .into_any_element()
}

/// Whether a step has anything to open below its line.
fn expandable(call: &ToolCall) -> bool {
    !call.output.is_empty() || call.output_blob.is_some() || !call.files.is_empty()
}

fn render_tool(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    item: &Item,
    theme: &gpui_kit::component::Theme,
    window: &mut Window,
    cx: &App,
) -> impl IntoElement {
    let ItemBody::Tool(call) = &item.body else { return v_flex() };
    let running = item.status == ItemStatus::Streaming;
    let failed = item.status == ItemStatus::Failed;
    let key = item.id;
    let can_open = expandable(call);
    let open = can_open && this.expanded.contains(&key);
    let edit = this.edit_diff(item).filter(|_| !running);
    let mut changes: (u32, u32) = call.files.iter().fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
    if changes == (0, 0)
        && let Some(diff) = &edit
    {
        changes = (diff.additions(), diff.deletions());
    }
    let status: AnyElement = if running {
        spinner(("tool-spin", key.0), theme)
    } else if failed {
        Icon::new(IconName::CircleX).xsmall().text_color(theme.danger).into_any_element()
    } else {
        div().into_any_element()
    };
    let title: SharedString = if call.title.is_empty() { call.name.clone().into() } else { call.title.clone().into() };
    let mono = matches!(call.kind, ToolKind::Command | ToolKind::Read | ToolKind::Edit | ToolKind::Search);
    let hits = this.hits(key, Part::Title);
    let inspect = weak.clone();
    let full: SharedString = format::full_timestamp(key.created_ms()).into();
    v_flex()
        .child(
            crate::ui::focusable_row(h_flex().id(("tool", key.0)), &crate::ui::row_focus(("tool-focus", key.0), window, cx), toggle(weak, key), theme)
                .group("tool-row")
                .gap_2()
                .min_h_6()
                .px_1()
                .rounded(theme.radius)
                .text_sm()
                .cursor_default()
                .hover(|s| s.bg(theme.muted))
                .when(open, |el| el.bg(theme.muted))
                .when(can_open, |el| {
                    el.on_click({
                        let weak = weak.clone();
                        move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| this.toggle_expanded(key, cx));
                        }
                    })
                })
                .child(tool_icon(call.kind).xsmall().text_color(theme.muted_foreground))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(mono, |el| el.font_family(theme.mono_font_family.clone()))
                        .text_color(if failed { theme.danger } else { theme.foreground })
                        .child(marked(title, &hits, theme)),
                )
                .when(changes != (0, 0), |el| {
                    el.child(div().text_xs().text_color(theme.success).child(format!("+{}", changes.0)))
                        .child(div().text_xs().text_color(theme.danger).child(format!("−{}", changes.1)))
                })
                .when_some(call.exit_code.filter(|c| *c != 0), |el, code| {
                    el.child(div().text_xs().text_color(theme.danger).child(format!("exit {code}")))
                })
                .child(
                    h_flex()
                        .gap_0p5()
                        .opacity(0.)
                        .group_hover("tool-row", |s| s.opacity(1.))
                        .child(
                            div()
                                .id(("tool-time", key.0))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format::timestamp(key.created_ms(), now_ms()))
                                .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx)),
                        )
                        .child(
                            Button::new(("inspect", key.0))
                                .ghost()
                                .xsmall()
                                .icon(Lucide::ScanSearch)
                                .named_tooltip("Inspect: full input and output")
                                // Shown on hover only, so Tab skips it: Enter
                                // opens the row, whose Inspect button shows.
                                .tab_stop(false)
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let _ = inspect.update(cx, |this, cx| this.inspect(key, false, window, cx));
                                }),
                        ),
                )
                // Fixed trailing lanes, filled or not, so every row's
                // actions and chevron sit on the same spine.
                .child(div().flex_none().w_4().flex().justify_center().child(status))
                .child(
                    div()
                        .flex_none()
                        .w_4()
                        .flex()
                        .justify_center()
                        .text_color(theme.muted_foreground)
                        .when(can_open, |el| el.child(chevron(this, key, open, cx))),
                ),
        )
        .when_some(edit, |el, diff| {
            let open = this.diffs_open.contains(&key);
            let toggle = weak.clone();
            el.child(div().ml_6().mt_0p5().mb_1().child(super::edits::render(
                ("edit-diff", key),
                &diff,
                open,
                move |_, cx| {
                    let _ = toggle.update(cx, |this, cx| this.toggle_diff(key, cx));
                },
                theme,
            )))
        })
        .when(open, |el| el.child(render_tool_details(this, weak, item, call, theme)))
        .children(tool_extras(this, weak, item, call, theme, cx))
        .children(this.mcp_app(&call.call_id))
}

/// What a finished call links to: the thread it started, or the MCP App it
/// returned (drawn sandboxed beside the thread).
fn tool_extras(this: &ThreadView, weak: &WeakEntity<ThreadView>, item: &Item, call: &ToolCall, theme: &gpui_kit::component::Theme, cx: &App) -> Option<AnyElement> {
    if item.status == ItemStatus::Streaming {
        return None;
    }
    // An app already drawn in place under the step needs no page card.
    if let Some(app) = super::delivery::mcp_app(&call.output).filter(|_| this.mcp_app(&call.call_id).is_none()) {
        let (weak, key) = (weak.clone(), item.id);
        let title = app.uri.trim_start_matches("ui://").to_owned();
        return Some(div().ml_6().child(super::delivery::page_card(("mcp-app", key.0), "App", &title, theme, move |window, cx| {
            let _ = weak.update(cx, |this, cx| this.show_page(&format!("mcp-app-{}", key.0), &app.html, window, cx));
        })).into_any_element());
    }
    let created = super::linked::created_thread_id(call).filter(|id| *id != this.id)?;
    let state = this.app.read(cx).state();
    let thread = state.threads.get(&created)?;
    let label = if thread.side { "Open chat" } else { "Open created thread" };
    let title = super::display_title(thread).to_owned();
    let weak = weak.clone();
    Some(
        h_flex()
            .ml_6()
            .mt_0p5()
            .gap_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(Lucide::MessagesSquare).xsmall())
            .child(div().min_w_0().truncate().child(title))
            .child(Button::new(("open-created", item.id.0)).ghost().xsmall().label(label).on_click(move |_, window, cx| {
                let _ = weak.update(cx, |this, cx| this.open_linked(created, window, cx));
            }))
            .into_any_element(),
    )
}

/// The output under an opened step, capped and starting at its end, and
/// what to do with it.
fn render_tool_details(this: &ThreadView, weak: &WeakEntity<ThreadView>, item: &Item, call: &ToolCall, theme: &gpui_kit::component::Theme) -> impl IntoElement {
    let key = item.id;
    let live = item.status == ItemStatus::Streaming;
    let (tail, cut) = output_peek(call);
    let (inspect, diff) = (weak.clone(), weak.clone());
    let has_files = !call.files.is_empty();
    v_flex()
        .ml_6()
        .mt_0p5()
        .mb_1()
        .gap_1()
        .when(!tail.is_empty(), |el| {
            el.child(
                v_flex()
                    .id(("tool-output", key.0))
                    .p_2()
                    .max_h(OUTPUT_CAP)
                    .overflow_y_scroll()
                    .track_scroll(&pinned_scroll(this, key, live))
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when(cut, |el| el.child(div().italic().pb_1().child("Earlier output not shown; Inspect has all of it")))
                    .child(tail.to_owned()),
            )
        })
        .when(tail.is_empty() && !has_files && !live, |el| el.child(div().text_xs().text_color(theme.muted_foreground).child("No output")))
        .child(
            h_flex()
                .gap_1()
                .child(Button::new(("inspect-open", key.0)).ghost().xsmall().icon(Lucide::ScanSearch).label("Inspect").on_click(
                    move |_, window, cx| {
                        let _ = inspect.update(cx, |this, cx| this.inspect(key, false, window, cx));
                    },
                ))
                .when(has_files, |el| {
                    el.child(Button::new(("open-diff", key.0)).ghost().xsmall().icon(Lucide::FileDiff).label("Open diff").on_click(
                        move |_, window, cx| {
                            let _ = diff.update(cx, |this, cx| this.inspect(key, true, window, cx));
                        },
                    ))
                })
                .when(!call.output.is_empty(), |el| el.child(Clipboard::new(("copy-output", key.0)).value(call.output.clone()))),
        )
}

/// The first words of a thought, on one line.
pub fn thought_preview(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut preview: String = flat.chars().take(140).collect();
    if flat.chars().count() > 140 {
        preview.push('…');
    }
    preview
}

/// Thinking: a line with the start of the thought, its body once opened.
pub(crate) fn render_reasoning(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    item: &Item,
    theme: &gpui_kit::component::Theme,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let ItemBody::Reasoning { text } = &item.body else { return div().into_any_element() };
    let key = item.id;
    let streaming = item.status == ItemStatus::Streaming;
    let open = this.expanded.contains(&key);
    let preview = thought_preview(text);
    let header = crate::ui::focusable_row(h_flex().id(("reasoning", key.0)), &crate::ui::row_focus(("reasoning-focus", key.0), window, cx), toggle(weak, key), theme)
        .gap_1p5()
        .min_h_6()
        .px_1()
        // The text stays on the column's edge; the ring and hover reach past it.
        .mx_neg_1()
        .rounded(theme.radius)
        .text_sm()
        .text_color(theme.muted_foreground)
        .cursor_default()
        .hover(|s| s.text_color(theme.foreground))
        .on_click({
            let weak = weak.clone();
            move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| this.toggle_expanded(key, cx));
            }
        })
        .child(Icon::new(Lucide::Brain).xsmall())
        .child(div().flex_none().child(if streaming {
            ShimmerText::new("Thinking…").id(("thinking", key.0)).into_any_element()
        } else {
            div().child("Thought").into_any_element()
        }))
        .when(!open && !preview.is_empty(), |el| {
            el.child(div().min_w_0().flex_1().truncate().text_color(theme.muted_foreground.opacity(0.8)).child(preview))
        })
        .child(chevron(this, key, open, cx));
    v_flex()
        .pt_2()
        .child(header)
        .when(open, |el| match this.markdown.get(&key).cloned() {
            Some(md) => el.child(
                div()
                    .id(("reasoning-body", key.0))
                    .max_h(OUTPUT_CAP)
                    .overflow_y_scroll()
                    .track_scroll(&pinned_scroll(this, key, streaming))
                    .pl_4()
                    .ml_1p5()
                    .border_l_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(TextView::new(&md).selectable(true)),
            ),
            None => el,
        })
        .into_any_element()
}

impl ThreadView {
    /// Remembers when a row was opened or closed, so its chevron turns.
    pub(crate) fn note_toggle(&mut self, key: ItemId) {
        self.toggled.retain(|_, at| at.elapsed() < CHEVRON_TURN);
        self.toggled.insert(key, Instant::now());
        if !self.expanded.contains(&key) {
            self.output_scroll.borrow_mut().remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{summary, thought_preview};
    use orbit_proto::ToolKind;

    #[test]
    fn a_group_reads_as_a_sentence_led_by_its_main_tool() {
        let (main, sentence) = summary(&[ToolKind::Read, ToolKind::Command, ToolKind::Read, ToolKind::Read, ToolKind::Command]);
        assert_eq!(main, ToolKind::Read);
        assert_eq!(sentence, "Read 3 files, ran 2 commands");
        assert_eq!(summary(&[ToolKind::Edit]).1, "Edited 1 file");
        assert_eq!(summary(&[ToolKind::Search, ToolKind::Search, ToolKind::Task]).1, "Ran 2 searches, started 1 subagent");
        assert_eq!(summary(&[]).1, "");
    }

    #[test]
    fn a_closed_thought_previews_its_start_on_one_line() {
        assert_eq!(thought_preview("The fee\n\nis applied  twice."), "The fee is applied twice.");
        let long = "word ".repeat(60);
        assert!(thought_preview(&long).ends_with('…'));
        assert_eq!(thought_preview(&long).chars().count(), 141);
    }
}
