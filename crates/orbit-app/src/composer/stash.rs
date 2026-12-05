//! The prompt stash: set a prompt aside and bring it back later.
//!
//! * **`mod+s` stashes** what the composer holds (text and attachments) and
//!   empties it. In an empty composer it brings back the only stashed
//!   prompt, or opens the stash when there are several.
//! * **Kept on the host** as drafts ([`DraftTarget::Stash`]), so a stashed
//!   prompt survives restarts, its attachments are never collected, and
//!   every window and client sees the same stash. It keeps up to
//!   [`MAX_STASHED`]; a full stash says so and keeps the prompt in the
//!   composer: nothing stashed is ever dropped by itself.
//! * **One stash for every composer**, as T3 Code has it: stash in one
//!   thread, restore in another.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::Composer;
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

/// A stashed prompt: its id and what was stashed.
pub(super) type Stashed = (u64, Draft);

/// The stash, newest first.
pub(super) fn entries(drafts: &std::collections::HashMap<DraftTarget, Draft>) -> Vec<Stashed> {
    let mut out: Vec<Stashed> = drafts
        .iter()
        .filter_map(|(target, draft)| match target {
            DraftTarget::Stash(id) => Some((*id, draft.clone())),
            _ => None,
        })
        .collect();
    out.sort_by_key(|(id, _)| std::cmp::Reverse(*id));
    out
}

/// A new entry's id: now, or just after the newest when the clock has not
/// moved on (two stashes in one millisecond, or a clock set back).
pub(super) fn next_id(now_ms: u64, stash: &[Stashed]) -> u64 {
    let newest = stash.iter().map(|(id, _)| *id).max().unwrap_or(0);
    now_ms.max(newest + 1)
}

/// How an entry reads in the list: its first line that says something.
pub(super) fn snippet(draft: &Draft) -> String {
    let line = draft.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    if !line.is_empty() {
        return line.to_owned();
    }
    match draft.attachments.as_slice() {
        [] => "(empty)".into(),
        [one] => one.name.clone(),
        many => format!("{} attachments", many.len()),
    }
}

impl Composer {
    pub(super) fn stash_entries(&self, cx: &App) -> Vec<Stashed> {
        entries(&self.app.read(cx).state().drafts)
    }

    /// `mod+s`: stash what is written, or bring a stashed prompt back.
    pub(super) fn stash_or_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::notification::Notification;
        let stash = self.stash_entries(cx);
        let has_content = self.has_text || !self.attachments.is_empty();
        if !has_content {
            match stash.as_slice() {
                [] => window.push_notification(Notification::info("Nothing stashed. Write a prompt, then stash it to keep it for later."), cx),
                [(id, _)] => self.restore_stashed(*id, window, cx),
                _ => {
                    if !self.stash_open {
                        self.close_popups_for(super::Popup::Stash, cx);
                    }
                    self.stash_open = !self.stash_open;
                    cx.notify();
                }
            }
            return;
        }
        if self.attaching() > 0 {
            window.push_notification(Notification::info("Attachments are still storing. Stash once they are in."), cx);
            return;
        }
        if stash.len() >= MAX_STASHED {
            let full = format!("The stash is full: it keeps up to {MAX_STASHED} prompts. Restore or delete one to stash this.");
            window.push_notification(Notification::warning(full), cx);
            self.close_popups_for(super::Popup::Stash, cx);
            self.stash_open = true;
            cx.notify();
            return;
        }
        let id = next_id(now_ms(), &stash);
        let draft = Draft {
            text: self.input.read(cx).value().trim_end().to_owned(),
            attachments: std::mem::take(&mut self.attachments),
            updated_ms: 0,
        };
        self.app.read(cx).send(Command::SaveDraft { target: DraftTarget::Stash(id), draft });
        self.recall.reset();
        self.completion = None;
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.on_text_changed(cx);
        self.clear_draft(cx);
        let keys = super::stash_keys();
        window.push_notification(Notification::info(format!("Stashed. {keys} in an empty composer brings it back.")), cx);
    }

    /// Puts a stashed prompt in the composer (after anything already
    /// written) and takes it out of the stash.
    pub(super) fn restore_stashed(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.app.read(cx).state().drafts.get(&DraftTarget::Stash(id)).cloned() else { return };
        for attachment in &draft.attachments {
            if !self.attachments.iter().any(|a| a.hash == attachment.hash) {
                self.attachments.push(attachment.clone());
            }
        }
        let typed = self.input.read(cx).value();
        let text = if typed.trim().is_empty() { draft.text.clone() } else { format!("{}\n\n{}", typed.trim_end(), draft.text) };
        self.replace_text(&text, window, cx);
        self.app.read(cx).send(Command::SaveDraft { target: DraftTarget::Stash(id), draft: Draft::default() });
        self.stash_open = false;
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn delete_stashed(&mut self, id: u64, cx: &mut Context<Self>) {
        self.app.read(cx).send(Command::SaveDraft { target: DraftTarget::Stash(id), draft: Draft::default() });
        if self.stash_entries(cx).len() <= 1 {
            self.stash_open = false;
        }
        cx.notify();
    }

    /// The toolbar's stash button: only while something is stashed, with
    /// how many.
    pub(super) fn render_stash_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.stash_entries(cx).len();
        if count == 0 {
            return None;
        }
        let keys = super::stash_keys();
        Some(
            Button::new("stash")
                .ghost()
                .small()
                .icon(Icon::new(Lucide::Archive))
                .label(count.to_string())
                .selected(self.stash_open)
                .tooltip(format!("Stashed prompts ({keys} stashes what you write)"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.stash_open {
                        this.close_popups_for(super::Popup::Stash, cx);
                    }
                    this.stash_open = !this.stash_open;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// The open stash, above the composer: newest first; a click restores.
    pub(super) fn render_stash(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.stash_open {
            return None;
        }
        let stash = self.stash_entries(cx);
        if stash.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let now = now_ms();
        let count = stash.len();
        let mut list = v_flex().gap_0p5();
        for (id, draft) in stash {
            let attachments = draft.attachments.len();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("stashed-{id}")))
                    .gap_2()
                    .pl_2()
                    .pr_1()
                    .py_0p5()
                    .rounded(theme.radius)
                    .text_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.muted))
                    .tooltip({
                        let full: SharedString = draft.text.chars().take(600).collect::<String>().into();
                        move |window, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.restore_stashed(id, window, cx)))
                    .child(div().flex_1().min_w_0().truncate().child(snippet(&draft)))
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
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(crate::format::relative_time(id.min(now), now)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("stashed-delete-{id}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(Lucide::Trash))
                            .named_tooltip("Delete this stashed prompt")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.delete_stashed(id, cx);
                            })),
                    ),
            );
        }
        Some(
            v_flex()
                .id("composer-stash")
                // The stack's one gap, as the banners and the queue.
                .mb_2()
                .p_1()
                .gap_1()
                .max_h(rems(18.))
                .overflow_y_scroll()
                .map(|el| crate::ui::floating(el, cx))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .child(
                    h_flex()
                        .px_2()
                        .pt_0p5()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(format!("Stash · newest first · {count} of {MAX_STASHED}"))
                        .child(div().flex_1())
                        .child(
                            Button::new("stash-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Close))
                                .named_tooltip("Close the stash")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.stash_open = false;
                                    cx.notify();
                                })),
                        ),
                )
                .child(list)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{entries, next_id, snippet};
    use orbit_proto::{Attachment, Draft, DraftTarget};

    fn draft(text: &str, attachments: usize) -> Draft {
        let attachment = |n| Attachment { name: format!("file{n}.png"), mime: "image/png".into(), hash: format!("h{n}"), size: 1 };
        Draft { text: text.into(), attachments: (0..attachments).map(attachment).collect(), updated_ms: 0 }
    }

    #[test]
    fn the_stash_lists_newest_first_and_ignores_other_drafts() {
        let mut drafts = std::collections::HashMap::new();
        drafts.insert(DraftTarget::Home, draft("home", 0));
        drafts.insert(DraftTarget::Stash(10), draft("older", 0));
        drafts.insert(DraftTarget::Stash(20), draft("newer", 0));
        let ids: Vec<u64> = entries(&drafts).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, vec![20, 10]);
    }

    #[test]
    fn ids_never_collide_even_when_the_clock_does() {
        let stash = vec![(500, draft("a", 0))];
        assert_eq!(next_id(1_000, &stash), 1_000);
        assert_eq!(next_id(500, &stash), 501, "same millisecond");
        assert_eq!(next_id(100, &stash), 501, "a clock set back");
        assert_eq!(next_id(7, &[]), 7);
    }

    #[test]
    fn an_entry_reads_as_its_first_line_or_its_attachments() {
        assert_eq!(snippet(&draft("\n  Fix the parser\nthen test", 0)), "Fix the parser");
        assert_eq!(snippet(&draft("", 1)), "file0.png");
        assert_eq!(snippet(&draft("  ", 3)), "3 attachments");
    }
}
