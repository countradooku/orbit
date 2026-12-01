//! GPUI keystrokes as DevTools `Input.dispatchKeyEvent` parameters.
//!
//! A page reads `key`, `code` and the legacy `keyCode`, and Chrome's editing
//! (Backspace, arrows, Enter) follows the Windows virtual key code, so each
//! key gets all three, laid out as on a US keyboard. Keys that type text
//! carry it, so the page sees `keydown`, `keypress` and `input` in order;
//! text from an input method arrives separately (`Input.insertText`).

use gpui_kit::{Keystroke, Modifiers};
use serde_json::{Value, json};

/// The DevTools modifier bits: Alt 1, Ctrl 2, Meta 4, Shift 8.
pub(crate) fn modifier_bits(modifiers: &Modifiers) -> u8 {
    (modifiers.alt as u8) | (modifiers.control as u8) << 1 | (modifiers.platform as u8) << 2 | (modifiers.shift as u8) << 3
}

/// How a key is known to a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyInfo {
    /// `KeyboardEvent.key`: the character, or the key's name.
    pub key: String,
    /// `KeyboardEvent.code`: the physical key on a US layout.
    pub code: &'static str,
    /// The Windows virtual key code (`keyCode`).
    pub key_code: u32,
    /// What the key types, if it types anything.
    pub text: Option<String>,
}

/// The page's view of `keystroke`. `None` for keys a page never sees
/// (a bare modifier, or a name Orbit doesn't know).
pub(crate) fn key_info(keystroke: &Keystroke) -> Option<KeyInfo> {
    let name = keystroke.key.as_str();
    let m = &keystroke.modifiers;
    // Only Shift (and AltGr, which arrives as the character) keeps a key typing.
    let types = !(m.control || m.platform || m.alt);
    let (code, key_code, named) = physical(name)?;
    let key = match (named, keystroke.key_char.as_deref()) {
        (Some(named), _) => named.to_owned(),
        (None, Some(text)) if !text.is_empty() && types => text.to_owned(),
        (None, _) if m.shift => shifted(name).to_owned(),
        (None, _) => name.to_owned(),
    };
    let text = match name {
        "enter" if types => Some("\r".to_owned()),
        _ if named.is_some() && name != "space" => None,
        _ if types => keystroke.key_char.clone().filter(|t| !t.is_empty() && !t.chars().any(char::is_control)),
        _ => None,
    };
    Some(KeyInfo { key, code, key_code, text })
}

/// `Input.dispatchKeyEvent` parameters for a press of `keystroke`.
pub(crate) fn key_down(keystroke: &Keystroke, repeat: bool) -> Option<Value> {
    let info = key_info(keystroke)?;
    let mut params = json!({
        "type": if info.text.is_some() { "keyDown" } else { "rawKeyDown" },
        "modifiers": modifier_bits(&keystroke.modifiers),
        "key": info.key,
        "code": info.code,
        "windowsVirtualKeyCode": info.key_code,
        "nativeVirtualKeyCode": info.key_code,
        "autoRepeat": repeat,
    });
    if let Some(text) = info.text {
        params["text"] = Value::String(text.clone());
        params["unmodifiedText"] = Value::String(text);
    }
    let commands = mac_commands(keystroke);
    if !commands.is_empty() {
        params["commands"] = json!(commands);
    }
    Some(params)
}

/// `Input.dispatchKeyEvent` parameters for the release of `keystroke`.
pub(crate) fn key_up(keystroke: &Keystroke) -> Option<Value> {
    let info = key_info(keystroke)?;
    Some(json!({
        "type": "keyUp",
        "modifiers": modifier_bits(&keystroke.modifiers),
        "key": info.key,
        "code": info.code,
        "windowsVirtualKeyCode": info.key_code,
        "nativeVirtualKeyCode": info.key_code,
    }))
}

/// macOS: Chrome's renderer leaves editing shortcuts to the system's key
/// bindings, which a headless page doesn't have, so they travel as editing
/// commands with the key.
fn mac_commands(keystroke: &Keystroke) -> Vec<&'static str> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let m = &keystroke.modifiers;
    let select = m.shift;
    let command = match (keystroke.key.as_str(), m.platform, m.alt) {
        ("a", true, false) => "selectAll",
        ("z", true, false) if select => "redo",
        ("z", true, false) => "undo",
        ("left", true, _) if select => "moveToBeginningOfLineAndModifySelection",
        ("left", true, _) => "moveToBeginningOfLine",
        ("right", true, _) if select => "moveToEndOfLineAndModifySelection",
        ("right", true, _) => "moveToEndOfLine",
        ("up", true, _) if select => "moveToBeginningOfDocumentAndModifySelection",
        ("up", true, _) => "moveToBeginningOfDocument",
        ("down", true, _) if select => "moveToEndOfDocumentAndModifySelection",
        ("down", true, _) => "moveToEndOfDocument",
        ("left", false, true) if select => "moveWordLeftAndModifySelection",
        ("left", false, true) => "moveWordLeft",
        ("right", false, true) if select => "moveWordRightAndModifySelection",
        ("right", false, true) => "moveWordRight",
        ("backspace", false, true) => "deleteWordBackward",
        ("backspace", true, false) => "deleteToBeginningOfLine",
        ("delete", false, true) => "deleteWordForward",
        _ => return Vec::new(),
    };
    vec![command]
}

/// The key's `code`, virtual key code and, for keys that don't type, its
/// `key` name.
fn physical(name: &str) -> Option<(&'static str, u32, Option<&'static str>)> {
    const LETTERS: [&str; 26] = [
        "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL", "KeyM", "KeyN",
        "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX", "KeyY", "KeyZ",
    ];
    const DIGITS: [&str; 10] = ["Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9"];
    const F_KEYS: [&str; 24] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15", "F16", "F17", "F18",
        "F19", "F20", "F21", "F22", "F23", "F24",
    ];
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let lower = c.to_ascii_lowercase();
        if lower.is_ascii_lowercase() {
            let ix = (lower as u8 - b'a') as usize;
            return Some((LETTERS[ix], u32::from(lower.to_ascii_uppercase()), None));
        }
        if c.is_ascii_digit() {
            return Some((DIGITS[(c as u8 - b'0') as usize], u32::from(c), None));
        }
        let digit = |d: usize| Some((DIGITS[d], 48 + d as u32, None));
        return match c {
            ')' => digit(0),
            '!' => digit(1),
            '@' => digit(2),
            '#' => digit(3),
            '$' => digit(4),
            '%' => digit(5),
            '^' => digit(6),
            '&' => digit(7),
            '*' => digit(8),
            '(' => digit(9),
            ';' | ':' => Some(("Semicolon", 186, None)),
            '=' | '+' => Some(("Equal", 187, None)),
            ',' | '<' => Some(("Comma", 188, None)),
            '-' | '_' => Some(("Minus", 189, None)),
            '.' | '>' => Some(("Period", 190, None)),
            '/' | '?' => Some(("Slash", 191, None)),
            '`' | '~' => Some(("Backquote", 192, None)),
            '[' | '{' => Some(("BracketLeft", 219, None)),
            '\\' | '|' => Some(("Backslash", 220, None)),
            ']' | '}' => Some(("BracketRight", 221, None)),
            '\'' | '"' => Some(("Quote", 222, None)),
            // A character of another layout: no US key, but the page still gets it.
            _ => Some(("", 0, None)),
        };
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some((F_KEYS[n - 1], 111 + n as u32, Some(F_KEYS[n - 1])));
    }
    Some(match name {
        "space" => ("Space", 32, Some(" ")),
        "enter" => ("Enter", 13, Some("Enter")),
        "tab" => ("Tab", 9, Some("Tab")),
        "backspace" => ("Backspace", 8, Some("Backspace")),
        "delete" => ("Delete", 46, Some("Delete")),
        "insert" => ("Insert", 45, Some("Insert")),
        "escape" => ("Escape", 27, Some("Escape")),
        "left" => ("ArrowLeft", 37, Some("ArrowLeft")),
        "up" => ("ArrowUp", 38, Some("ArrowUp")),
        "right" => ("ArrowRight", 39, Some("ArrowRight")),
        "down" => ("ArrowDown", 40, Some("ArrowDown")),
        "home" => ("Home", 36, Some("Home")),
        "end" => ("End", 35, Some("End")),
        "pageup" => ("PageUp", 33, Some("PageUp")),
        "pagedown" => ("PageDown", 34, Some("PageDown")),
        "menu" => ("ContextMenu", 93, Some("ContextMenu")),
        _ => return None,
    })
}

/// What Shift makes of an unshifted key name on a US layout (`ctrl-shift-1`
/// is `!` to a page).
fn shifted(name: &str) -> &str {
    match name {
        "1" => "!",
        "2" => "@",
        "3" => "#",
        "4" => "$",
        "5" => "%",
        "6" => "^",
        "7" => "&",
        "8" => "*",
        "9" => "(",
        "0" => ")",
        "-" => "_",
        "=" => "+",
        "[" => "{",
        "]" => "}",
        "\\" => "|",
        ";" => ":",
        "'" => "\"",
        "," => "<",
        "." => ">",
        "/" => "?",
        "`" => "~",
        _ if name.len() == 1 => {
            // Letters: their capital.
            match name.as_bytes()[0] {
                b'a'..=b'z' => &"ABCDEFGHIJKLMNOPQRSTUVWXYZ"[(name.as_bytes()[0] - b'a') as usize..][..1],
                _ => name,
            }
        }
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(text: &'static str, key_char: Option<&str>) -> Keystroke {
        let mut keystroke = Keystroke::parse(text).unwrap();
        keystroke.key_char = key_char.map(str::to_owned);
        keystroke
    }

    #[test]
    fn letters_type_their_character() {
        let down = key_down(&stroke("a", Some("a")), false).unwrap();
        assert_eq!(down["type"], "keyDown");
        assert_eq!(down["key"], "a");
        assert_eq!(down["code"], "KeyA");
        assert_eq!(down["windowsVirtualKeyCode"], 65);
        assert_eq!(down["text"], "a");
        assert_eq!(down["modifiers"], 0);

        let shifted = key_down(&stroke("shift-a", Some("A")), false).unwrap();
        assert_eq!(shifted["key"], "A");
        assert_eq!(shifted["text"], "A");
        assert_eq!(shifted["modifiers"], 8);
        assert_eq!(key_up(&stroke("shift-a", Some("A"))).unwrap()["type"], "keyUp");
    }

    #[test]
    fn shortcuts_type_nothing_and_carry_their_modifiers() {
        let ctrl_a = key_down(&stroke("ctrl-a", None), false).unwrap();
        assert_eq!(ctrl_a["type"], "rawKeyDown");
        assert_eq!(ctrl_a["key"], "a");
        assert!(ctrl_a.get("text").is_none());
        assert_eq!(ctrl_a["modifiers"], 2);

        let all = key_down(&stroke("ctrl-alt-shift-cmd-k", None), true).unwrap();
        assert_eq!(all["modifiers"], 1 | 2 | 4 | 8);
        assert_eq!(all["key"], "K");
        assert_eq!(all["autoRepeat"], true);
    }

    #[test]
    fn named_keys_have_their_names_and_editing_codes() {
        let enter = key_down(&stroke("enter", Some("\n")), false).unwrap();
        assert_eq!((enter["type"].as_str(), enter["key"].as_str(), enter["text"].as_str()), (Some("keyDown"), Some("Enter"), Some("\r")));
        assert_eq!(enter["windowsVirtualKeyCode"], 13);

        let backspace = key_down(&stroke("backspace", None), false).unwrap();
        assert_eq!((backspace["type"].as_str(), backspace["code"].as_str()), (Some("rawKeyDown"), Some("Backspace")));
        assert_eq!(backspace["windowsVirtualKeyCode"], 8);

        let left = key_down(&stroke("shift-left", None), false).unwrap();
        assert_eq!((left["key"].as_str(), left["windowsVirtualKeyCode"].as_u64()), (Some("ArrowLeft"), Some(37)));

        let space = key_down(&stroke("space", Some(" ")), false).unwrap();
        assert_eq!((space["key"].as_str(), space["text"].as_str()), (Some(" "), Some(" ")));

        let f5 = key_down(&stroke("f5", None), false).unwrap();
        assert_eq!((f5["key"].as_str(), f5["windowsVirtualKeyCode"].as_u64()), (Some("F5"), Some(116)));
        assert!(key_down(&stroke("tab", None), false).unwrap().get("text").is_none());
    }

    #[test]
    fn punctuation_maps_to_its_us_key() {
        let question = key_down(&stroke("shift-/", Some("?")), false).unwrap();
        assert_eq!((question["key"].as_str(), question["code"].as_str()), (Some("?"), Some("Slash")));
        assert_eq!(question["windowsVirtualKeyCode"], 191);
        let bang = key_info(&stroke("!", Some("!"))).unwrap();
        assert_eq!((bang.code, bang.key_code), ("Digit1", 49));
        let ctrl_shift_one = key_info(&stroke("ctrl-shift-1", None)).unwrap();
        assert_eq!(ctrl_shift_one.key, "!");
        // Another layout's character still types.
        let e = key_down(&stroke("é", Some("é")), false).unwrap();
        assert_eq!((e["key"].as_str(), e["text"].as_str()), (Some("é"), Some("é")));
    }

    #[test]
    fn unknown_keys_are_not_sent() {
        assert_eq!(key_info(&stroke("capslock", None)), None);
    }
}
