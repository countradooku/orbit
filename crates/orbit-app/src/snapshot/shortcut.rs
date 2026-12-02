//! SnapShot's global shortcut as text (`cmd-shift-2`): reading it, saying
//! it, and checking it against what else uses the keys.

use std::fmt;

/// A key chord: modifiers and one key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

/// The keys a chord can end in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// `a`–`z`.
    Letter(char),
    /// `0`–`9`.
    Digit(u8),
    /// F1–F12.
    Function(u8),
    Space,
}

/// The chord SnapShot starts with: on macOS ⌘⇧2 (⌘⇧3, 4 and 5 are the
/// system's screenshots), elsewhere Ctrl+Shift+2.
pub fn default_text() -> &'static str {
    if cfg!(target_os = "macos") { "cmd-shift-2" } else { "ctrl-shift-2" }
}

/// Why a chord can't be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Not a chord Orbit can read.
    Unreadable,
    /// No modifier, or Shift alone: it would take a key from typing.
    NeedsModifier,
    /// The system uses it (named).
    System(&'static str),
    /// One of Orbit's own shortcuts (the command named).
    Orbit(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Unreadable => write!(f, "Write it as modifiers and a key, such as {}.", default_text()),
            Problem::NeedsModifier => write!(f, "Add Ctrl, Alt or {}: Shift alone would take a key from typing.", cmd_name()),
            Problem::System(what) => write!(f, "The system uses it for {what}."),
            Problem::Orbit(command) => write!(f, "Orbit uses it for “{command}”."),
        }
    }
}

fn cmd_name() -> &'static str {
    if cfg!(target_os = "macos") { "Cmd" } else { "Super" }
}

impl Chord {
    /// Reads `cmd-shift-2` (also `ctrl+alt+s`, `Super-Space`): modifiers,
    /// then one key. `mod` is Cmd on macOS and Ctrl elsewhere.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        let parts: Vec<&str> = text.split(['-', '+']).filter(|p| !p.is_empty()).collect();
        let (key, modifiers) = parts.split_last()?;
        let mut chord = Chord { cmd: false, ctrl: false, alt: false, shift: false, key: Key::parse(key)? };
        for modifier in modifiers {
            match *modifier {
                "cmd" | "command" | "super" | "win" | "meta" => chord.cmd = true,
                "ctrl" | "control" => chord.ctrl = true,
                "alt" | "option" | "opt" => chord.alt = true,
                "shift" => chord.shift = true,
                "mod" => {
                    if cfg!(target_os = "macos") {
                        chord.cmd = true
                    } else {
                        chord.ctrl = true
                    }
                }
                _ => return None,
            }
        }
        Some(chord)
    }

    /// The chord as settings and keymaps write it: `cmd-shift-2`.
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("ctrl".to_owned());
        }
        if self.alt {
            parts.push("alt".to_owned());
        }
        if self.shift {
            parts.push("shift".to_owned());
        }
        if self.cmd {
            parts.push("cmd".to_owned());
        }
        parts.push(self.key.text());
        parts.join("-")
    }

    /// The chord as a person reads it: `⌘⇧2` on macOS, `Ctrl+Shift+2` elsewhere.
    pub fn label(&self) -> String {
        if cfg!(target_os = "macos") {
            let mut out = String::new();
            for (on, glyph) in [(self.ctrl, "⌃"), (self.alt, "⌥"), (self.shift, "⇧"), (self.cmd, "⌘")] {
                if on {
                    out.push_str(glyph);
                }
            }
            out.push_str(&self.key.label());
            out
        } else {
            let mut parts = Vec::new();
            for (on, name) in [(self.ctrl, "Ctrl"), (self.alt, "Alt"), (self.shift, "Shift"), (self.cmd, "Super")] {
                if on {
                    parts.push(name.to_owned());
                }
            }
            parts.push(self.key.label());
            parts.join("+")
        }
    }

    /// What is wrong with using this chord as a global shortcut, if
    /// anything: it needs a modifier besides Shift, and mustn't be one the
    /// system or `orbit` (Orbit's own bindings, as chord texts and their
    /// commands) uses.
    pub fn problem(&self, orbit: impl IntoIterator<Item = (String, String)>) -> Option<Problem> {
        if !(self.cmd || self.ctrl || self.alt) {
            return Some(Problem::NeedsModifier);
        }
        if let Some(what) = system_use(self) {
            return Some(Problem::System(what));
        }
        let text = self.text();
        orbit.into_iter().find(|(keys, _)| Chord::parse(keys).is_some_and(|c| c.text() == text)).map(|(_, command)| Problem::Orbit(command))
    }
}

impl Key {
    fn parse(text: &str) -> Option<Self> {
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_lowercase() => Some(Key::Letter(c)),
            (Some(c), None) if c.is_ascii_digit() => Some(Key::Digit(c as u8 - b'0')),
            _ if text == "space" => Some(Key::Space),
            _ => {
                let n: u8 = text.strip_prefix('f')?.parse().ok()?;
                (1..=12).contains(&n).then_some(Key::Function(n))
            }
        }
    }

    fn text(&self) -> String {
        match self {
            Key::Letter(c) => c.to_string(),
            Key::Digit(d) => d.to_string(),
            Key::Function(n) => format!("f{n}"),
            Key::Space => "space".to_owned(),
        }
    }

    fn label(&self) -> String {
        match self {
            Key::Letter(c) => c.to_ascii_uppercase().to_string(),
            Key::Space => "Space".to_owned(),
            other => other.text().to_uppercase(),
        }
    }
}

/// What the system does with a chord, for the common system shortcuts.
fn system_use(chord: &Chord) -> Option<&'static str> {
    let only = |cmd: bool, ctrl: bool, alt: bool, shift: bool| {
        chord.cmd == cmd && chord.ctrl == ctrl && chord.alt == alt && chord.shift == shift
    };
    if cfg!(target_os = "macos") {
        match chord.key {
            Key::Digit(3 | 4 | 5 | 6) if only(true, false, false, true) => Some("screenshots"),
            Key::Digit(3 | 4) if only(true, true, false, true) => Some("screenshots to the clipboard"),
            Key::Space if only(true, false, false, false) || only(true, false, true, false) => Some("Spotlight"),
            Key::Space if only(false, true, false, false) => Some("switching input sources"),
            Key::Letter('q' | 'w' | 'h' | 'm' | 'c' | 'v' | 'x' | 'z' | 'a' | 's')
                if only(true, false, false, false) =>
            {
                Some("an app command every app has")
            }
            Key::Letter('q') if only(true, true, false, false) => Some("locking the screen"),
            _ => None,
        }
    } else {
        match chord.key {
            Key::Function(4) if only(false, false, true, false) => Some("closing windows"),
            Key::Letter('t') if only(false, true, true, false) => Some("opening a terminal"),
            Key::Letter('l') if only(true, false, false, false) => Some("locking the screen"),
            Key::Letter('s') if only(true, false, false, true) => Some("screenshots"),
            Key::Letter('c' | 'v' | 'x' | 'z' | 'a' | 's') if only(false, true, false, false) => {
                Some("an app command every app has")
            }
            Key::Space if only(true, false, false, false) => Some("switching input sources"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_read_and_write_back() {
        let chord = Chord::parse("Shift+Cmd+2").unwrap();
        assert_eq!(chord.text(), "shift-cmd-2");
        assert_eq!(Chord::parse("ctrl-alt-f5").unwrap().key, Key::Function(5));
        assert_eq!(Chord::parse("super-space").unwrap(), Chord { cmd: true, ctrl: false, alt: false, shift: false, key: Key::Space });
        assert!(Chord::parse("ctrl-shift").is_none());
        assert!(Chord::parse("hyper-a").is_none());
        assert!(Chord::parse("ctrl-f13").is_none());
        assert!(Chord::parse(default_text()).is_some());
    }

    #[test]
    fn chords_that_would_collide_are_refused() {
        let none = Vec::<(String, String)>::new;
        assert_eq!(Chord::parse("shift-a").unwrap().problem(none()), Some(Problem::NeedsModifier));
        assert_eq!(Chord::parse(default_text()).unwrap().problem(none()), None);
        let orbit = vec![("cmd-shift-2".to_owned(), "Toggle terminal".to_owned()), ("ctrl-shift-2".to_owned(), "Toggle terminal".to_owned())];
        assert_eq!(
            Chord::parse(default_text()).unwrap().problem(orbit),
            Some(Problem::Orbit("Toggle terminal".into()))
        );
        if cfg!(target_os = "macos") {
            assert_eq!(Chord::parse("cmd-shift-4").unwrap().problem(none()), Some(Problem::System("screenshots")));
            assert_eq!(Chord::parse("cmd-shift-2").unwrap().label(), "⇧⌘2");
        } else {
            assert_eq!(Chord::parse("ctrl-alt-t").unwrap().problem(none()), Some(Problem::System("opening a terminal")));
            assert_eq!(Chord::parse("ctrl-shift-2").unwrap().label(), "Ctrl+Shift+2");
        }
        assert!(Problem::NeedsModifier.to_string().contains("Shift alone"));
    }
}
