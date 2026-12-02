//! Orbit's terminal view: a GPUI Kit terminal emulator on `alacritty_terminal`.
//!
//! [`TerminalView`] is source agnostic. Feed it the bytes a PTY (or a remote
//! host) produced with [`TerminalView::feed`], and wire its
//! [`TerminalEvent::Input`] and [`TerminalEvent::Resize`] back to the source:
//!
//! ```ignore
//! let view = cx.new(|cx| TerminalView::new(window, cx));
//! cx.subscribe(&view, move |_, event, _| match event {
//!     TerminalEvent::Input(bytes) => { terminals.input(id, bytes); }
//!     TerminalEvent::Resize { cols, rows } => { terminals.resize(id, TermSize::new(*cols, *rows)).ok(); }
//!     _ => {}
//! }).detach();
//! ```
//!
//! Call [`init`] once after `gpui_kit::init` to register the key bindings.
//!
//! The view answers the terminal queries programs rely on (device
//! attributes, cursor position, colors), so shells such as fish do not stall
//! at startup (T3 Code #6058), and it reports the mouse only in the modes a
//! program asked for.

mod colors;
mod element;
mod keys;
mod links;
mod mouse;
mod view;

pub use colors::Palette;
pub use keys::{encode_keystroke, encode_paste};
pub use view::{FindStatus, MAX_FIND_MATCHES, TerminalEvent, TerminalView};

use gpui_kit::{App, KeyBinding, NoAction, actions};

/// The key context of a focused terminal. Bind to it to add terminal-only
/// shortcuts, or bind [`NoAction`] to it to send another key to the shell.
pub const KEY_CONTEXT: &str = "Terminal";

/// Lines of scrollback kept by default.
pub const DEFAULT_SCROLLBACK: usize = 10_000;

/// The terminal's own font, when the application sets one: a family, and a
/// size in pixels on the same footing as the theme's `mono_font_size` (zoom
/// already applied). Unset, or for a part left `None`, terminals use the
/// theme's monospace family and size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TerminalFont {
    pub family: Option<gpui_kit::SharedString>,
    pub size: Option<gpui_kit::Pixels>,
}

impl gpui_kit::Global for TerminalFont {}

actions!(
    terminal,
    [
        /// Copies the selection to the clipboard.
        Copy,
        /// Pastes the clipboard into the shell (bracketed when the shell asks).
        Paste,
        /// Clears the scrollback and asks the shell to redraw its prompt.
        Clear,
        /// Selects everything in the scrollback and on screen.
        SelectAll,
        /// Scrolls the scrollback up one line.
        ScrollLineUp,
        /// Scrolls the scrollback down one line.
        ScrollLineDown,
        /// Scrolls the scrollback up one screen.
        ScrollPageUp,
        /// Scrolls the scrollback down one screen.
        ScrollPageDown,
        /// Scrolls to the start of the scrollback.
        ScrollToTop,
        /// Scrolls back to the live screen.
        ScrollToBottom,
    ]
);

/// Registers the terminal's key bindings. Call once at startup, after
/// `gpui_kit::init` and before building menus.
///
/// Keys a shell or TUI needs (Tab, Escape, every Ctrl and Alt chord, the
/// function and editing keys) go to the shell while a terminal is focused:
/// see [`bind_shell_keys`]. Ctrl+C copies only while there is a selection;
/// otherwise it interrupts.
pub fn init(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    let mut bindings = vec![
        KeyBinding::new("shift-pageup", ScrollPageUp, ctx),
        KeyBinding::new("shift-pagedown", ScrollPageDown, ctx),
        KeyBinding::new("shift-home", ScrollToTop, ctx),
        KeyBinding::new("shift-end", ScrollToBottom, ctx),
        KeyBinding::new("ctrl-shift-up", ScrollLineUp, ctx),
        KeyBinding::new("ctrl-shift-down", ScrollLineDown, ctx),
    ];
    #[cfg(target_os = "macos")]
    bindings.extend([
        KeyBinding::new("cmd-c", Copy, ctx),
        KeyBinding::new("cmd-v", Paste, ctx),
        KeyBinding::new("cmd-k", Clear, ctx),
        KeyBinding::new("cmd-a", SelectAll, ctx),
    ]);
    #[cfg(not(target_os = "macos"))]
    bindings.extend([
        // The last binding of an action is the one menus show.
        KeyBinding::new("ctrl-insert", Copy, ctx),
        KeyBinding::new("ctrl-shift-c", Copy, ctx),
        KeyBinding::new("shift-insert", Paste, ctx),
        KeyBinding::new("ctrl-shift-v", Paste, ctx),
        KeyBinding::new("ctrl-shift-k", Clear, ctx),
        KeyBinding::new("ctrl-shift-a", SelectAll, ctx),
    ]);
    // Windows Terminal convention: Ctrl+V pastes (left out of `shell_keys`).
    #[cfg(target_os = "windows")]
    bindings.push(KeyBinding::new("ctrl-v", Paste, ctx));
    cx.bind_keys(bindings);
    bind_shell_keys(cx);
}

/// Binds every key of [`shell_keys`] to [`NoAction`] in the terminal's key
/// context, so it reaches the shell instead of a window or app shortcut
/// (T3 Code #731, #6362).
///
/// GPUI ranks a binding without a context as deep as the focused element,
/// and of equally deep bindings the one registered last wins. An app that
/// binds context-free keys after [`init`] (`mod-n` is Ctrl+N off macOS)
/// calls this again once all its own defaults are bound, and binds its
/// terminal-only shortcuts after that.
pub fn bind_shell_keys(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys(shell_keys().iter().map(|key| KeyBinding::new(key, NoAction, ctx)));
}

/// The keys that always go to the shell while a terminal is focused, as
/// keystroke specs: every key the terminal encodes for a program, except
/// the scrolling and clipboard keys bound in [`init`].
///
/// Left to the app: Cmd chords on macOS, Ctrl+Shift+letter elsewhere
/// (a terminal cannot tell Ctrl+Shift+X from Ctrl+X), Ctrl+Tab, Ctrl+`,
/// and Ctrl with digits, `=`, `-`, `,` and `.`.
pub fn shell_keys() -> &'static [String] {
    static KEYS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| {
        let own = |key: &str| {
            matches!(
                key,
                "shift-pageup" | "shift-pagedown" | "shift-home" | "shift-end" | "ctrl-shift-up" | "ctrl-shift-down"
            ) || (cfg!(not(target_os = "macos")) && matches!(key, "shift-insert" | "ctrl-insert"))
                || (cfg!(target_os = "windows") && key == "ctrl-v")
        };
        let mut keys: Vec<String> = [
            "escape",
            "alt-escape",
            "tab",
            "shift-tab",
            "alt-tab",
            "enter",
            "shift-enter",
            "alt-enter",
            "backspace",
            "alt-backspace",
            "ctrl-backspace",
            "ctrl-space",
            "alt-space",
            "ctrl-[",
            "ctrl-]",
            "ctrl-\\",
            "ctrl-/",
            "alt-.",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        const NAVIGATION: [&str; 10] = ["up", "down", "left", "right", "home", "end", "pageup", "pagedown", "insert", "delete"];
        for key in NAVIGATION {
            for modifiers in ["", "shift-", "alt-", "ctrl-", "ctrl-shift-", "ctrl-alt-", "alt-shift-"] {
                keys.push(format!("{modifiers}{key}"));
            }
        }
        for n in 1..=12 {
            for modifiers in ["", "shift-", "alt-", "ctrl-"] {
                keys.push(format!("{modifiers}f{n}"));
            }
        }
        for letter in 'a'..='z' {
            for modifiers in ["ctrl-", "alt-", "ctrl-alt-"] {
                keys.push(format!("{modifiers}{letter}"));
            }
        }
        keys.retain(|key| !own(key));
        keys
    })
}
