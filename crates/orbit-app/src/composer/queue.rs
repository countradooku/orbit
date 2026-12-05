//! Queued messages, above the composer: edit in place, send now, reorder.
//!
//! * **Edit** in the row itself (click the text, or Alt+Up from an empty
//!   composer for the latest): Enter saves, Esc cancels, an empty save
//!   removes the message. The edit is saved on the host, so it is what runs.
//! * **Send now** steers the running turn with that message (or starts it
//!   when nothing runs); with nothing typed, the composer's alternate send
//!   key does it for the oldest one.
//! * **Reorder** by dragging a row or from its menu (Move to front, up,
//!   down); the host re-issues ids so every client sees the same order.
//! * **Two at a time.** The first two show; "Show n more" opens the rest.
//! * **Held.** Stopping a turn (or a restart) holds the queue;
//!   the header says so and Resume sends it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape as InputEscape, InputEvent, InputToken, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::Composer;
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

/// A queued message being edited in its row.
///
/// Moving another message ahead of it makes the host re-issue it under a
/// new id (queue order is id order), so the edit follows the message: when
/// its id leaves the queue, the new queued message with the same text and
/// attachments takes its place, and the edit stays open with what was typed.
pub(super) struct QueueEdit {
    item: ItemId,
    /// The message as the host has it, to recognize it under a new id.
    original: (String, usize),
    /// The queue's ids when the edit was last matched; a re-issued message
    /// is one that was not among them.
    known: Vec<ItemId>,
    input: Entity<TextareaState>,
    _subscription: Subscription,
}

/// Where a queue edit's message went: `Some(id)` (unchanged or re-issued),
/// or `None` when it is no longer queued (sent or removed).
fn follow(item: ItemId, original: &(String, usize), known: &[ItemId], queued: &[Queued]) -> Option<ItemId> {
    if queued.iter().any(|(id, _, _)| *id == item) {
        return Some(item);
    }
    queued
        .iter()
        .find(|(id, text, attachments)| !known.contains(id) && (text, *attachments) == (&original.0, original.1))
        .map(|(id, _, _)| *id)
}

/// The queue panel of a thread. Mount it above the thread's composer.
#[derive(IntoElement)]
pub struct QueuePanel {
    thread: ThreadId,
    composer: Entity<Composer>,
}

impl QueuePanel {
    pub fn new(thread: ThreadId, composer: &Entity<Composer>) -> Self {
        Self { thread, composer: composer.clone() }
    }
}

/// A queued message: id, text, attachment count.
type Queued = (ItemId, String, usize);

/// What a dragged row carries.
#[derive(Clone)]
struct QueueDrag {
    item: ItemId,
    text: SharedString,
}

struct QueueDragPreview(SharedString);

impl Render for QueueDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .max_w(rems(28.))
            .px_3()
            .py_1p5()
            .gap_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.drag_border)
            .bg(theme.popover)
            .shadow_md()
            .text_sm()
            .child(Icon::new(Lucide::Clock).xsmall().text_color(theme.muted_foreground))
            .child(div().truncate().child(self.0.clone()))
    }
}

impl Composer {
    pub(super) fn queued(&self, cx: &App) -> Vec<Queued> {
        let Some(thread) = self.thread_id() else { return Vec::new() };
        let Some(timeline) = self.app.read(cx).state().timeline(thread) else { return Vec::new() };
        timeline
            .items()
            .iter()
            .filter(|i| i.status == ItemStatus::Queued)
            .filter_map(|i| match &i.body {
                ItemBody::User(m) => Some((i.id, m.text.clone(), m.attachments.len())),
                _ => None,
            })
            .collect()
    }

    fn run(&self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.app.update(cx, |app, cx| app.run(command, window, cx));
    }

    /// Sends the oldest queued message now. Returns whether there was one.
    pub(super) fn steer_oldest_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (Some(thread), Some((item, _, _))) = (self.thread_id(), self.queued(cx).into_iter().next()) else {
            return false;
        };
        self.run(Command::SteerQueued { thread, item }, window, cx);
        true
    }

    /// Alt+Up: edit the latest queued message. Returns whether there was one.
    pub(super) fn edit_last_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((item, text, _)) = self.queued(cx).pop() else { return false };
        self.start_queue_edit(item, &text, window, cx);
        true
    }

    fn start_queue_edit(&mut self, item: ItemId, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Mentions and skills show as chips, as they did when written; the
        // space after a chip that ends the message (trimmed by the send) is
        // put back, so typing goes on after it.
        let skills: Vec<String> = self
            .app
            .read(cx)
            .state()
            .provider_for(&self.config)
            .map(|p| super::menu::skill_menu_commands(p).into_iter().map(|c| c.name).collect())
            .unwrap_or_default();
        let content = super::tokens::chip_content(text, &skills);
        let input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).auto_grow(1, 8).submit_on_enter(true);
            state.set_value(content, window, cx);
            state
        });
        crate::voice::register_field(crate::voice::Field::textarea(&input), cx);
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                this.save_queue_edit(window, cx);
            }
        });
        input.update(cx, |input, cx| {
            let end = input.value().len();
            input.set_selected_range(end..end, cx);
            input.focus(window, cx);
        });
        let queued = self.queued(cx);
        let original = queued
            .iter()
            .find(|(id, _, _)| *id == item)
            .map(|(_, text, attachments)| (text.clone(), *attachments))
            .unwrap_or_else(|| (text.to_owned(), 0));
        let known = queued.into_iter().map(|(id, _, _)| id).collect();
        self.queue_edit = Some(QueueEdit { item, original, known, input, _subscription: subscription });
        cx.notify();
    }

    /// Keeps an open edit on its message when the host re-issues it under a
    /// new id (another message moved past it). A message that left the
    /// queue for good (sent, removed) waits for a moment: the removal and
    /// its re-issued copy can arrive in separate batches.
    pub(super) fn follow_queue_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &self.queue_edit else { return };
        let Some(thread) = self.thread_id() else { return };
        let still_there = self.app.read(cx).state().timeline(thread).and_then(|t| t.get(edit.item)).is_some_and(|i| i.status == ItemStatus::Queued);
        if still_there {
            return;
        }
        let queued = self.queued(cx);
        if queued.is_empty() {
            // Nothing left to edit: the row and its field are gone.
            self.queue_edit = None;
            return;
        }
        let edit = self.queue_edit.as_mut().expect("checked above");
        if let Some(item) = follow(edit.item, &edit.original, &edit.known, &queued) {
            edit.item = item;
            edit.known = queued.into_iter().map(|(id, _, _)| id).collect();
        }
    }

    pub(super) fn save_queue_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(thread), Some(edit)) = (self.thread_id(), self.queue_edit.take()) else { return };
        let text = edit.input.read(cx).value().trim().to_owned();
        self.run(Command::EditQueued { thread, item: edit.item, text }, window, cx);
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn cancel_queue_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.queue_edit.take().is_some() {
            self.input.update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        }
    }
}

impl RenderOnce for QueuePanel {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let composer = self.composer.read(cx);
        let queued = composer.queued(cx);
        if queued.is_empty() {
            return div().into_any_element();
        }
        let editing = composer.queue_edit.as_ref().map(|e| (e.item, e.input.clone()));
        let held = composer.app.read(cx).state().live.get(&self.thread).is_some_and(|l| l.queue_held);
        let expanded = composer.queue_expanded;
        let theme = cx.theme().clone();
        let thread = self.thread;
        let count = queued.len();
        // An edit past the first two keeps its row in view.
        let editing_at = editing.as_ref().and_then(|(id, _)| queued.iter().position(|(q, _, _)| q == id));
        let shown = shown_rows(count, expanded, editing_at);
        let mut list = v_flex().gap_1().mb_2();
        let resume = self.composer.clone();
        list = list.child(
            h_flex()
                .px_1()
                .gap_1p5()
                .text_xs()
                .text_color(if held { theme.warning } else { theme.muted_foreground })
                .child(Icon::new(if held { Lucide::CirclePause } else { Lucide::Clock }).xsmall())
                .child(match (held, count) {
                    (true, 1) => "1 message held: it waits until you resume".to_owned(),
                    (true, n) => format!("{n} messages held: Resume sends them in this order"),
                    (false, 1) => "1 message waits for this turn to end".to_owned(),
                    (false, n) => format!("{n} messages wait for this turn to end, in this order"),
                })
                .child(div().flex_1())
                .when(!held, |el| el.child("Alt+↑ edits the last"))
                .when(held, |el| {
                    el.child(
                        Button::new(("queue-resume", thread.0))
                            .xsmall()
                            .outline()
                            .icon(Icon::new(Lucide::Play))
                            .label("Resume")
                            .tooltip("Send the held messages, oldest first")
                            .on_click(move |_, window, cx| resume.update(cx, |c, cx| c.resume_queue(window, cx))),
                    )
                }),
        );
        for (ix, (item, text, attachments)) in queued.into_iter().enumerate().take(shown) {
            let composer = self.composer.clone();
            if let Some((_, input)) = editing.as_ref().filter(|(id, _)| *id == item) {
                let (save, cancel, esc) = (composer.clone(), composer.clone(), composer.clone());
                list = list.child(
                    v_flex()
                        .id(("queue-edit", item.0))
                        .gap_1()
                        .px_3()
                        .py_2()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.ring)
                        .bg(theme.popover)
                        .capture_action(move |_: &InputEscape, window, cx| {
                            esc.update(cx, |c, cx| c.cancel_queue_edit(window, cx));
                            cx.stop_propagation();
                        })
                        .child(Textarea::new(input).appearance(false).token({
                            let muted = theme.muted_foreground;
                            move |token, _, _| {
                                let icon = super::chip_icon(token.token().id());
                                InputToken::new(token).icon(icon.text_color(muted))
                            }
                        }))
                        .child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                // Cancel and Save name the keys' results;
                                // only the empty save needs saying.
                                .child("Save it empty to remove it")
                                .child(div().flex_1())
                                .child(Button::new(("queue-cancel", item.0)).ghost().xsmall().label("Cancel").tooltip("Cancel (Esc)").on_click(
                                    move |_, window, cx| cancel.update(cx, |c, cx| c.cancel_queue_edit(window, cx)),
                                ))
                                .child(Button::new(("queue-save", item.0)).primary().xsmall().label("Save").tooltip("Save (Enter)").on_click(
                                    move |_, window, cx| save.update(cx, |c, cx| c.save_queue_edit(window, cx)),
                                )),
                        ),
                );
                continue;
            }
            let (edit, steer, menu) = (composer.clone(), composer.clone(), composer.clone());
            let edit_text = text.clone();
            let menu_text = text.clone();
            let drag = QueueDrag { item, text: text.clone().into() };
            let drop_target = composer.clone();
            list = list.child(
                h_flex()
                    .id(("queued", item.0))
                    .gap_2()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .rounded(theme.radius)
                    // The muted fill alone marks a waiting message; the
                    // edge shows only while a row is dragged over it.
                    .border_1()
                    .border_color(transparent_black())
                    .bg(theme.muted)
                    .text_sm()
                    .cursor_grab()
                    .on_drag(drag, |drag: &QueueDrag, _, _, cx| cx.new(|_| QueueDragPreview(drag.text.clone())))
                    .drag_over::<QueueDrag>(|style, _, _, cx| style.border_color(cx.theme().drag_border))
                    .on_drop(move |drag: &QueueDrag, window, cx| {
                        if drag.item != item {
                            drop_target.update(cx, |c, cx| {
                                c.run(Command::MoveQueued { thread, item: drag.item, to: ix as u32 }, window, cx)
                            });
                        }
                    })
                    .child(
                        div()
                            .id(("queued-text", item.0))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .cursor_text()
                            .on_click(move |_, window, cx| {
                                edit.update(cx, |c, cx| c.start_queue_edit(item, &edit_text, window, cx))
                            })
                            .child(text),
                    )
                    .when(attachments > 0, |el| {
                        el.child(
                            h_flex()
                                .gap_0p5()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(Lucide::Paperclip).xsmall())
                                .child(attachments.to_string()),
                        )
                    })
                    .child(
                        Button::new(("queued-steer", item.0))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(Lucide::Zap))
                            .label("Send now")
                            .tooltip("Send it into the running turn now")
                            .on_click(move |_, window, cx| {
                                steer.update(cx, |c, cx| c.run(Command::SteerQueued { thread, item }, window, cx))
                            }),
                    )
                    .child(Button::new(("queued-menu", item.0)).ghost().xsmall().icon(IconName::Ellipsis).named_tooltip("Queued message actions").dropdown_menu(
                        move |menu_builder, _, _| {
                            let move_to = |to: usize| {
                                let composer = menu.clone();
                                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                                    composer.update(cx, |c, cx| {
                                        c.run(Command::MoveQueued { thread, item, to: to as u32 }, window, cx)
                                    })
                                }
                            };
                            let (edit, remove) = (menu.clone(), menu.clone());
                            let text = menu_text.clone();
                            menu_builder
                                .item(PopupMenuItem::new("Edit").icon(Lucide::Pencil).on_click(move |_, window, cx| {
                                    let text = text.clone();
                                    edit.update(cx, |c, cx| c.start_queue_edit(item, &text, window, cx))
                                }))
                                .separator()
                                .item(PopupMenuItem::new("Move to front").disabled(ix == 0).on_click(move_to(0)))
                                .item(PopupMenuItem::new("Move up").disabled(ix == 0).on_click(move_to(ix.saturating_sub(1))))
                                .item(PopupMenuItem::new("Move down").disabled(ix + 1 >= count).on_click(move_to(ix + 1)))
                                .separator()
                                .item(PopupMenuItem::new("Remove").icon(Lucide::Trash).on_click(move |_, window, cx| {
                                    remove.update(cx, |c, cx| {
                                        c.run(Command::EditQueued { thread, item, text: String::new() }, window, cx)
                                    })
                                }))
                        },
                    )),
            );
        }
        if count > shown || (expanded && count > COLLAPSED_ROWS) {
            let toggle = self.composer.clone();
            let label = if count > shown { format!("Show {} more", count - shown) } else { "Show fewer".to_owned() };
            list = list.child(
                h_flex().px_1().child(
                    Button::new(("queue-more", thread.0))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(if count > shown { IconName::ChevronDown } else { IconName::ChevronUp }))
                        .label(label)
                        .on_click(move |_, _, cx| {
                            toggle.update(cx, |c, cx| {
                                c.queue_expanded = !c.queue_expanded;
                                cx.notify();
                            })
                        }),
                ),
            );
        }
        list.into_any_element()
    }
}

/// Queued messages shown before "Show more".
const COLLAPSED_ROWS: usize = 2;

/// How many of `count` queued messages show: two, all when expanded, and
/// always the one being edited.
fn shown_rows(count: usize, expanded: bool, editing_at: Option<usize>) -> usize {
    if expanded {
        return count;
    }
    count.min(COLLAPSED_ROWS.max(editing_at.map_or(0, |at| at + 1)))
}

#[cfg(test)]
mod tests {
    use super::{Queued, follow, shown_rows};
    use orbit_proto::ItemId;

    fn q(id: u64, text: &str) -> Queued {
        (ItemId(id), text.to_owned(), 0)
    }

    #[test]
    fn an_edit_follows_its_message_to_a_new_id() {
        let original = ("second".to_owned(), 0);
        let known = [ItemId(1), ItemId(2), ItemId(3)];
        // Still queued: nothing to follow.
        assert_eq!(follow(ItemId(2), &original, &known, &[q(1, "first"), q(2, "second"), q(3, "third")]), Some(ItemId(2)));
        // "third" moved to the front: "first" and "second" were re-issued.
        let after = [q(3, "third"), q(4, "first"), q(5, "second")];
        assert_eq!(follow(ItemId(2), &original, &known, &after), Some(ItemId(5)));
    }

    #[test]
    fn an_edit_tells_identical_messages_apart_by_what_is_new() {
        let original = ("again".to_owned(), 0);
        // Two identical messages; the edited one (2) is re-issued as 4,
        // while 3 keeps its id.
        let known = [ItemId(1), ItemId(2), ItemId(3)];
        let after = [q(1, "x"), q(3, "again"), q(4, "again")];
        assert_eq!(follow(ItemId(2), &original, &known, &after), Some(ItemId(4)));
    }

    #[test]
    fn the_queue_shows_two_until_asked_and_always_the_edited_one() {
        assert_eq!(shown_rows(1, false, None), 1);
        assert_eq!(shown_rows(5, false, None), 2);
        assert_eq!(shown_rows(5, true, None), 5);
        assert_eq!(shown_rows(5, false, Some(3)), 4, "the edited message stays in view");
        assert_eq!(shown_rows(5, false, Some(0)), 2);
    }

    #[test]
    fn a_sent_message_has_nowhere_to_go() {
        let original = ("gone".to_owned(), 0);
        assert_eq!(follow(ItemId(2), &original, &[ItemId(1), ItemId(2)], &[q(1, "first")]), None);
        // Same text but attachments differ: not the same message.
        let other = [(ItemId(9), "gone".to_owned(), 2)];
        assert_eq!(follow(ItemId(2), &original, &[ItemId(2)], &other), None);
    }
}
