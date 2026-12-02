//! Typing anywhere goes to the composer: a letter typed while the thread
//! (or Home) has focus but no text field does lands in the composer, and so
//! does a paste. The views call [`Composer::redirect_key`] from their
//! `on_key_down`, which only sees keys no action took, so shortcuts keep
//! working.

use gpui_kit::*;

use super::Composer;

/// What a key typed outside any text field does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Redirect {
    /// Type these characters into the composer.
    Text(String),
    /// Paste the clipboard into the composer, as its own paste does.
    Paste,
}

/// Whether `keystroke` is typing worth redirecting: printable text with at
/// most Shift held (Alt is left alone: on a Mac it types symbols people use
/// as shortcuts), or the paste key (`secondary`: Cmd on a Mac, else Ctrl).
/// Spaces, Enter, Tab and Escape keep their meaning where focus is.
pub(super) fn redirect(keystroke: &Keystroke, secondary: bool) -> Option<Redirect> {
    let m = &keystroke.modifiers;
    if secondary && keystroke.key == "v" && !m.shift && !m.alt {
        return Some(Redirect::Paste);
    }
    if m.control || m.platform || m.alt || m.function {
        return None;
    }
    let text = keystroke.key_char.as_deref()?;
    let printable = !text.is_empty() && !text.chars().any(|c| c.is_control() || c.is_whitespace());
    printable.then(|| Redirect::Text(text.to_owned()))
}

impl Composer {
    /// Sends a key typed outside any text field to the composer. Returns
    /// whether it did, so the caller stops the event.
    pub fn redirect_key(composer: &Entity<Self>, event: &KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
        let secondary = event.keystroke.modifiers.secondary(cx);
        let Some(redirect) = redirect(&event.keystroke, secondary) else { return false };
        Composer::focus(composer, window, cx);
        composer.update(cx, |this, cx| match redirect {
            Redirect::Text(text) => {
                this.input.update(cx, |input, cx| input.insert(text, window, cx));
                this.on_text_changed(cx);
            }
            Redirect::Paste => {
                let Some(item) = cx.read_from_clipboard() else { return };
                if !this.paste(&item, window, cx)
                    && let Some(text) = item.text()
                {
                    this.input.update(cx, |input, cx| input.insert(text, window, cx));
                    this.on_text_changed(cx);
                }
            }
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Redirect, redirect};
    use gpui_kit::Keystroke;

    fn key(source: &'static str) -> Keystroke {
        Keystroke::parse(source).unwrap()
    }

    fn typed(source: &'static str, char: &str) -> Keystroke {
        Keystroke { key_char: Some(char.into()), ..key(source) }
    }

    #[test]
    fn letters_and_pastes_go_to_the_composer() {
        assert_eq!(redirect(&typed("a", "a"), false), Some(Redirect::Text("a".into())));
        assert_eq!(redirect(&typed("shift-a", "A"), false), Some(Redirect::Text("A".into())));
        assert_eq!(redirect(&typed("é", "é"), false), Some(Redirect::Text("é".into())));
        assert_eq!(redirect(&key("cmd-v"), true), Some(Redirect::Paste));
        assert_eq!(redirect(&key("ctrl-v"), true), Some(Redirect::Paste));
    }

    #[test]
    fn shortcuts_and_whitespace_keep_their_meaning() {
        assert_eq!(redirect(&key("ctrl-a"), false), None);
        assert_eq!(redirect(&key("cmd-k"), true), None);
        assert_eq!(redirect(&typed("alt-e", "´"), false), None, "Alt types symbols used as shortcuts");
        assert_eq!(redirect(&typed("space", " "), false), None, "space scrolls");
        assert_eq!(redirect(&typed("enter", "\n"), false), None);
        assert_eq!(redirect(&key("escape"), false), None);
        assert_eq!(redirect(&key("f5"), false), None, "no character");
        assert_eq!(redirect(&key("cmd-shift-v"), true), None, "paste as text is its own key");
    }
}
