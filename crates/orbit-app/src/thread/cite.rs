//! Cite: part of a reply goes into the composer as a quote chip, with what
//! the user says about it. The chip carries the quote and the comment to
//! the agent as one context attachment, and clicking it in the composer
//! scrolls back to the reply (`Composer`'s `RevealItem`).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::composer::{Composer, ContextChip};

/// The quote as the dialog shows it: its first lines.
fn preview(quote: &str) -> String {
    const LINES: usize = 6;
    let lines: Vec<&str> = quote.trim().lines().collect();
    let mut out = lines.iter().take(LINES).copied().collect::<Vec<_>>().join("\n");
    if lines.len() > LINES {
        out.push_str("\n…");
    }
    out
}

/// Asks for a comment on `quote`, then adds the citation to `composer`.
pub(crate) fn open(
    thread: ThreadId,
    item: ItemId,
    quote: String,
    composer: Entity<Composer>,
    window: &mut Window,
    cx: &mut App,
) {
    let comment = cx.new(|cx| TextareaState::new(window, cx).placeholder("What about it? (optional)"));
    comment.update(cx, |input, cx| input.focus(window, cx));
    let shown = preview(&quote);
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let (comment, composer, quote) = (comment.clone(), composer.clone(), quote.clone());
        dialog
            .title("Cite in your message")
            .w(px(520.))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("cite-quote")
                            .max_h(rems(10.))
                            .overflow_y_scroll()
                            .pl_3()
                            .border_l_2()
                            .border_color(theme.border)
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .whitespace_normal()
                            .child(shown.clone()),
                    )
                    .child(Textarea::new(&comment).h(rems(5.))),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cite-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("cite-add").primary().label("Add to message"))),
            )
            .on_ok(move |_, window, cx| {
                let comment = comment.read(cx).value().to_string();
                let chip = ContextChip::Citation { thread, item, quote: quote.clone(), comment };
                composer.update(cx, |c, cx| c.add_context(chip, window, cx));
                Composer::focus(&composer, window, cx);
                true
            })
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_quotes_show_their_first_lines() {
        let quote = (1..=9).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let shown = super::preview(&quote);
        assert!(shown.starts_with("line 1\n") && shown.ends_with("line 6\n…"));
        assert_eq!(super::preview("  one line \n"), "one line");
    }
}
