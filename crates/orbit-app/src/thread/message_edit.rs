//! Editing one of your earlier messages in place ("Edit and resend").
//!
//! The bubble becomes a text field with the message's attachments (each can
//! be dropped), "Restore files too" and Cancel / Resend. Resend replaces the
//! rest of the thread from that message on; with files restored, the
//! workspace first goes back to how it was before that turn. Esc cancels,
//! Ctrl+Enter (Cmd+Enter) resends.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;
use crate::format;
use crate::ui::NamedTooltip as _;

/// The message being edited.
pub(crate) struct MessageEdit {
    pub item: ItemId,
    turn: u32,
    input: Entity<TextareaState>,
    attachments: Vec<Attachment>,
    restore_files: bool,
    /// The thread works in a project, so it has files to restore.
    has_files: bool,
    _subscription: Subscription,
}

impl MessageEdit {
    /// What Resend sends: the trimmed text and the attachments kept.
    fn message(&self, cx: &App) -> (String, Vec<Attachment>) {
        (self.input.read(cx).value().trim().to_owned(), self.attachments.clone())
    }
}

/// Whether a message of `text` with `attachments` can be sent.
pub(crate) fn sendable(text: &str, attachments: &[Attachment]) -> bool {
    !text.trim().is_empty() || !attachments.is_empty()
}

impl ThreadView {
    /// Opens `item` (one of your messages) for editing in place.
    pub(crate) fn start_edit(&mut self, item: ItemId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = self.app.read(cx).state().timeline(self.id).and_then(|t| t.get(item)).cloned() else { return };
        let ItemBody::User(message) = found.body else { return };
        if let Some(old) = self.editing.take() {
            self.remeasure_item(old.item, cx);
        }
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 14).default_value(message.text.clone()));
        crate::voice::register_field(crate::voice::Field::textarea(&input), cx);
        let subscription = cx.subscribe_in(&input, window, move |this, _, event: &InputEvent, window, cx| match event {
            // The field grows with its text: the row is measured again.
            InputEvent::Change => this.remeasure_item(item, cx),
            InputEvent::PressEnter { secondary: true, .. } => this.submit_edit(window, cx),
            _ => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let has_files = self.thread(cx).is_some_and(|t| t.project.is_some());
        self.editing = Some(MessageEdit {
            item,
            turn: found.turn,
            input,
            attachments: message.attachments,
            restore_files: has_files,
            has_files,
            _subscription: subscription,
        });
        self.remeasure_item(item, cx);
        cx.notify();
    }

    pub(crate) fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = self.editing.take() {
            self.remeasure_item(edit.item, cx);
            crate::composer::Composer::focus(&self.composer.clone(), window, cx);
            cx.notify();
        }
    }

    pub(crate) fn submit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.as_ref() else { return };
        let (text, attachments) = edit.message(cx);
        if !sendable(&text, &attachments) || self.busy {
            return;
        }
        // The engine refuses an archived thread's edit, but the files would
        // be restored first: refuse here, before anything changes.
        if self.thread(cx).is_some_and(|t| t.archived) {
            window.push_notification(
                gpui_kit::component::notification::Notification::error("This thread is archived. Unarchive it to continue.")
                    .title("Couldn’t resend"),
                cx,
            );
            return;
        }
        let (item, turn, restore) = (edit.item, edit.turn, edit.restore_files && edit.has_files);
        self.editing = None;
        self.dismissed = None;
        crate::review::resend_edited(self.app.clone(), self.id, item, turn, text, attachments, restore, window, cx);
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        crate::composer::Composer::focus(&self.composer.clone(), window, cx);
        cx.notify();
    }

    fn drop_edit_attachment(&mut self, hash: &str, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.as_mut() else { return };
        edit.attachments.retain(|a| a.hash != hash);
        let item = edit.item;
        self.remeasure_item(item, cx);
        cx.notify();
    }

    /// Measures the row showing `item` again (its height changed).
    pub(crate) fn remeasure_item(&mut self, item: ItemId, cx: &mut Context<Self>) {
        if let Some(&row) = self.item_row.get(&item) {
            self.scroller.update(cx, |s, cx| {
                let _ = s.remeasure_items(row..row + 1, cx);
            });
        }
    }
}

/// The bubble while it is edited.
pub(crate) fn render(edit: &MessageEdit, weak: &WeakEntity<ThreadView>, busy: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (text, attachments) = edit.message(cx);
    let can_send = sendable(&text, &attachments) && !busy;
    let turn = edit.turn;
    let id = edit.item;
    let on = |f: fn(&mut ThreadView, &mut Window, &mut Context<ThreadView>)| {
        let weak = weak.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| f(this, window, cx));
        }
    };
    v_flex()
        .id(("edit-message", id.0))
        .w_full()
        .gap_2()
        .p_3()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.ring)
        .bg(theme.background)
        .key_context("MessageEdit")
        .capture_key_down({
            let weak = weak.clone();
            move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    let _ = weak.update(cx, |this, cx| this.cancel_edit(window, cx));
                }
            }
        })
        .child(Textarea::new(&edit.input).small())
        .when(!edit.attachments.is_empty(), |el| {
            el.child(h_flex().gap_1().flex_wrap().children(edit.attachments.iter().map(|a| {
                let hash = a.hash.clone();
                let weak = weak.clone();
                h_flex()
                    .gap_1()
                    .pl_2()
                    .pr_0p5()
                    .py_0p5()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::Paperclip).xsmall())
                    .child(a.name.clone())
                    .child(format::bytes(a.size))
                    .child(
                        Button::new(SharedString::from(format!("edit-drop-{}", a.hash)))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .named_tooltip(format!("Don’t send {}", a.name))
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| this.drop_edit_attachment(&hash, cx));
                            }),
                    )
            })))
        })
        .child(
            h_flex()
                .gap_2()
                .child(
                    Checkbox::new(("edit-restore", id.0))
                        .small()
                        .label(format!("Restore files to before turn {turn} too"))
                        .checked(edit.restore_files && edit.has_files)
                        .disabled(!edit.has_files)
                        .tooltip(if edit.has_files {
                            "The new reply starts from the files as they were when you first sent this"
                        } else {
                            "This thread isn’t in a project, so it has no files to restore"
                        })
                        .on_click({
                            let weak = weak.clone();
                            move |checked: &bool, _, cx| {
                                let checked = *checked;
                                let _ = weak.update(cx, |this, cx| {
                                    if let Some(edit) = this.editing.as_mut() {
                                        edit.restore_files = checked;
                                        cx.notify();
                                    }
                                });
                            }
                        }),
                )
                .child(div().flex_1())
                .child(Button::new(("edit-cancel", id.0)).ghost().small().label("Cancel").tooltip("Esc").on_click(on(ThreadView::cancel_edit)))
                .child(
                    Button::new(("edit-resend", id.0))
                        .primary()
                        .small()
                        .label("Resend")
                        .disabled(!can_send)
                        .tooltip(if busy {
                            "Stop the current turn first"
                        } else if cfg!(target_os = "macos") {
                            "Replaces the rest of the thread from this message on (⌘↩)"
                        } else {
                            "Replaces the rest of the thread from this message on (Ctrl+Enter)"
                        })
                        .on_click(on(ThreadView::submit_edit)),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::sendable;
    use orbit_proto::Attachment;

    #[test]
    fn an_edit_needs_text_or_an_attachment() {
        let file = Attachment { name: "a.png".into(), mime: "image/png".into(), hash: "h".into(), size: 1 };
        assert!(sendable("again", &[]));
        assert!(sendable("  ", &[file]));
        assert!(!sendable(" \n ", &[]));
    }
}
