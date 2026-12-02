//! Hardware-keyboard shortcuts (an iPad's keyboard, an Android tablet's or
//! Chromebook's): the desktop keymap's keys where the phone has the same
//! action (`crates/orbit-app/src/actions.rs`, `defaults`), plus ⌘1–⌘4
//! for the tabs as iPad apps do. `mod` is ⌘ on Apple keyboards and Ctrl
//! elsewhere. ⌘/ (Ctrl+/) opens the list of them, also reachable from
//! More › Keyboard shortcuts, so they can be found without a manual.
//!
//! NSH matches the keys on the platform's thread and hands the app the
//! binding (UIKit's presses on iOS, `dispatchKeyEvent` on Android); a key
//! a focused text field uses itself (typing, ⌘Z there) stays the field's.

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::{ThreadAction, ThreadRow, ThreadSection};

use crate::store::{Route, Store, Tab};
use crate::ui::{caption, section_title, text_button};

/// What a shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Tab(Tab),
    /// The Threads tab, to search (desktop: the palette).
    Search,
    NextThread,
    PreviousThread,
    /// The next thread that needs you.
    NextAttention,
    Back,
    StopTurn,
    Changes,
    Terminal,
    Files,
    SettleThread,
    PinThread,
    Undo,
    ShowShortcuts,
}

/// A key and what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    /// In NSH's syntax (`nsh_core::keymap`).
    pub keys: &'static str,
    pub action: Action,
    pub label: &'static str,
    pub group: &'static str,
}

const fn s(keys: &'static str, action: Action, label: &'static str, group: &'static str) -> Shortcut {
    Shortcut { keys, action, label, group }
}

/// Every shortcut, in the order the list shows them. The desktop's key
/// for the same action where it has one.
pub const SHORTCUTS: &[Shortcut] = &[
    s("mod+1", Action::Tab(Tab::Inbox), "Inbox", "Go to"),
    s("mod+i", Action::Tab(Tab::Inbox), "Inbox", "Go to"),
    s("mod+2", Action::Tab(Tab::Threads), "Threads", "Go to"),
    s("mod+3", Action::Tab(Tab::Computers), "Computers", "Go to"),
    s("mod+4", Action::Tab(Tab::More), "More", "Go to"),
    s("mod+k", Action::Search, "Search threads", "Go to"),
    s("mod+[", Action::Back, "Back", "Go to"),
    s("shift+mod+]", Action::NextThread, "Next thread", "Threads"),
    s("shift+mod+[", Action::PreviousThread, "Previous thread", "Threads"),
    s("shift+mod+a", Action::NextAttention, "Next thread that needs you", "Threads"),
    s("shift+mod+s", Action::SettleThread, "Settle the thread", "Threads"),
    s("alt+mod+p", Action::PinThread, "Pin or unpin the thread", "Threads"),
    s("mod+z", Action::Undo, "Undo the last thread action", "Threads"),
    s("mod+.", Action::StopTurn, "Stop the agent", "Thread"),
    s("mod+r", Action::Changes, "Changes", "Thread"),
    s("mod+j", Action::Terminal, "Terminal", "Thread"),
    s("shift+mod+e", Action::Files, "Files", "Thread"),
    s("mod+/", Action::ShowShortcuts, "Keyboard shortcuts", "Help"),
];

/// `keys` as the keyboard prints them: "⇧⌘]" on Apple keyboards,
/// "Ctrl+Shift+]" elsewhere.
pub fn keycaps(keys: &str, apple: bool) -> String {
    let parts: Vec<&str> = keys.split('+').collect();
    let (key, modifiers) = parts.split_last().map(|(k, m)| (*k, m)).unwrap_or((keys, &[][..]));
    let key = match key {
        "enter" => if apple { "↩" } else { "Enter" }.to_owned(),
        "escape" => "Esc".to_owned(),
        k if k.len() == 1 => k.to_uppercase(),
        k => k.to_owned(),
    };
    let has = |m: &str| modifiers.contains(&m);
    if apple {
        // Apple's order: ⌃ ⌥ ⇧ ⌘.
        let mut out = String::new();
        for (name, glyph) in [("ctrl", "⌃"), ("alt", "⌥"), ("shift", "⇧"), ("mod", "⌘"), ("cmd", "⌘")] {
            if has(name) {
                out.push_str(glyph);
            }
        }
        out + &key
    } else {
        let mut out = Vec::new();
        for (name, word) in [("mod", "Ctrl"), ("ctrl", "Ctrl"), ("alt", "Alt"), ("shift", "Shift")] {
            if has(name) && !out.contains(&word) {
                out.push(word);
            }
        }
        out.push(&key);
        out.join("+")
    }
}

/// The thread after (`step` 1) or before (-1) `current` in the list's
/// order, wrapping; the first (or last) when none is open.
pub fn step_thread(rows: &[ThreadRow], current: Option<u64>, step: i32) -> Option<u64> {
    if rows.is_empty() {
        return None;
    }
    let len = rows.len() as i32;
    let at = current.and_then(|id| rows.iter().position(|r| r.id == id));
    let next = match at {
        Some(at) => (at as i32 + step).rem_euclid(len),
        None if step >= 0 => 0,
        None => len - 1,
    };
    Some(rows[next as usize].id)
}

/// The next thread that needs you after `current`, wrapping.
pub fn next_attention(rows: &[ThreadRow], current: Option<u64>) -> Option<u64> {
    let waiting: Vec<&ThreadRow> = rows.iter().filter(|r| r.section == ThreadSection::NeedsYou).collect();
    let at = current.and_then(|id| waiting.iter().position(|r| r.id == id));
    match at {
        Some(at) => waiting.get((at + 1) % waiting.len()).map(|r| r.id),
        None => waiting.first().map(|r| r.id),
    }
}

/// The open thread: beside the sidebar, or the top page.
fn open_thread(store: Store) -> Option<u64> {
    store.selected.get_untracked().or_else(|| {
        store.routes.with_untracked(|r| {
            r.iter().rev().find_map(|route| match route {
                Route::Thread(id) => Some(*id),
                _ => None,
            })
        })
    })
}

/// Shows `thread`, replacing the thread page on top when there is one.
fn show_thread(store: Store, thread: u64) {
    if store.layout.get_untracked().is_split() {
        store.select(thread);
        return;
    }
    if store.routes.with_untracked(|r| matches!(r.last(), Some(Route::Thread(_)))) {
        store.pop();
    }
    store.push(Route::Thread(thread));
}

/// Does `action`.
pub fn run(store: Store, action: Action) {
    let thread = open_thread(store);
    match action {
        Action::Tab(tab) => {
            store.truncate(1);
            store.tab.set(tab);
        }
        Action::Search => {
            store.truncate(1);
            store.tab.set(Tab::Threads);
        }
        Action::NextThread | Action::PreviousThread => {
            let step = if action == Action::NextThread { 1 } else { -1 };
            if let Some(next) = store.threads.with_untracked(|rows| step_thread(rows, thread, step)) {
                show_thread(store, next);
            }
        }
        Action::NextAttention => match store.threads.with_untracked(|rows| next_attention(rows, thread)) {
            Some(next) => show_thread(store, next),
            None => store.say("Nothing needs you."),
        },
        Action::Back => store.pop(),
        Action::StopTurn => {
            if let (Some(core), Some(thread)) = (store.core(), thread) {
                core.stop(thread);
            }
        }
        Action::Changes | Action::Terminal | Action::Files => {
            let Some(thread) = thread else { return };
            if action == Action::Changes && store.layout.get_untracked() == crate::layout::Layout::SplitPanel {
                store.side_panel.update(|open| *open = !*open);
                return;
            }
            store.push(match action {
                Action::Changes => Route::Review(thread),
                Action::Terminal => Route::Terminals(thread),
                _ => Route::Files(thread, String::new()),
            });
        }
        Action::SettleThread | Action::PinThread => {
            let Some(row) = thread.and_then(|id| store.threads.with_untracked(|rows| rows.iter().find(|r| r.id == id).cloned()))
            else {
                return;
            };
            let title = &row.title;
            let (act, label) = match action {
                Action::SettleThread if row.section == ThreadSection::Settled => (ThreadAction::Unsettle, format!("Woke “{title}”")),
                Action::SettleThread => (ThreadAction::Settle, format!("Settled “{title}”")),
                _ if row.pinned => (ThreadAction::Unpin, format!("Unpinned “{title}”")),
                _ => (ThreadAction::Pin, format!("Pinned “{title}”")),
            };
            store.act(row.id, act, label);
        }
        Action::Undo => {
            if store.undo.with_untracked(Option::is_some) {
                store.undo_last();
            }
        }
        Action::ShowShortcuts => store.shortcuts_open.update(|open| *open = !*open),
    }
}

/// Binds every shortcut for the window this is called in.
pub fn bind(store: Store) {
    for shortcut in SHORTCUTS {
        let action = shortcut.action;
        on_key(shortcut.keys, move |_| run(store, action));
    }
}

/// The list of shortcuts, over the app while open (⌘/ or More ›
/// Keyboard shortcuts); Escape or Done closes it.
pub fn shortcuts_sheet() -> impl IntoElement {
    let store = Store::get();
    when(move || store.shortcuts_open.get(), move || {
        on_key("escape", move |_| store.shortcuts_open.set(false));
        let apple = apple_keys();
        let mut groups: Vec<&'static str> = Vec::new();
        for shortcut in SHORTCUTS {
            if !groups.contains(&shortcut.group) {
                groups.push(shortcut.group);
            }
        }
        view()
            .absolute()
            .inset_0()
            .bg(move || theme().background)
            .test_id("shortcuts")
            .p_safe_area()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(move || theme().border)
                    .child(
                        text("Keyboard shortcuts")
                            .role(AccessibilityRole::Header)
                            .flex_1()
                            .text_size(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().foreground),
                    )
                    .child(text_button("Done", move || store.shortcuts_open.set(false))),
            )
            .child(
                scroll().flex_1().child(
                    view()
                        .pb_6()
                        .child(groups.into_iter().map(move |group| {
                            view().child(section_title(group)).child(
                                SHORTCUTS
                                    .iter()
                                    .filter(|s| s.group == group)
                                    .map(|s| {
                                        let caps = keycaps(s.keys, apple);
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .px_4()
                                            .py_2()
                                            .label(format!("{}: {caps}", s.label))
                                            .child(text(s.label).flex_1().text_size(px(15.0)).text_color(move || theme().foreground))
                                            .child(
                                                text(caps)
                                                    .px_2()
                                                    .py(px(2.0))
                                                    .rounded(move || theme().radius)
                                                    .bg(move || theme().muted)
                                                    .text_size(px(14.0))
                                                    .font_family("monospace")
                                                    .text_color(move || theme().muted_foreground),
                                            )
                                    })
                                    .collect::<Vec<_>>(),
                            )
                        }).collect::<Vec<_>>())
                        .child(caption("⌘ is Ctrl on keyboards without it.").px_4().pt_3()),
                ),
            )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, section: ThreadSection) -> ThreadRow {
        ThreadRow {
            id,
            project: None,
            title: format!("T{id}"),
            section,
            glyph: orbit_mobile::ThreadGlyph::Idle,
            status_label: String::new(),
            unread: false,
            pinned: false,
            pending: 0,
            queued: 0,
            updated_ms: 0,
            parent: None,
            snoozed_until: None,
        }
    }

    #[test]
    fn keys_read_as_each_keyboard_prints_them() {
        assert_eq!(keycaps("shift+mod+]", true), "⇧⌘]");
        assert_eq!(keycaps("alt+mod+p", true), "⌥⌘P");
        assert_eq!(keycaps("shift+mod+]", false), "Ctrl+Shift+]");
        assert_eq!(keycaps("mod+/", false), "Ctrl+/");
        assert_eq!(keycaps("escape", true), "Esc");
    }

    #[test]
    fn every_key_parses_and_none_is_bound_twice() {
        for (i, shortcut) in SHORTCUTS.iter().enumerate() {
            for apple in [true, false] {
                let parsed = nsh_core::keymap::Keystroke::parse_with(shortcut.keys, apple);
                assert!(parsed.is_ok(), "{}: {parsed:?}", shortcut.keys);
            }
            assert!(!SHORTCUTS[i + 1..].iter().any(|s| s.keys == shortcut.keys), "{} bound twice", shortcut.keys);
        }
    }

    #[test]
    fn the_desktop_keys_carry_over() {
        let keys = |action: Action| SHORTCUTS.iter().filter(|s| s.action == action).map(|s| s.keys).collect::<Vec<_>>();
        // As in crates/orbit-app/src/actions.rs (`defaults`), in NSH's syntax.
        assert!(keys(Action::Tab(Tab::Inbox)).contains(&"mod+i"));
        assert_eq!(keys(Action::NextAttention), ["shift+mod+a"]);
        assert_eq!(keys(Action::StopTurn), ["mod+."]);
        assert_eq!(keys(Action::Changes), ["mod+r"]);
        assert_eq!(keys(Action::Terminal), ["mod+j"]);
        assert_eq!(keys(Action::ShowShortcuts), ["mod+/"]);
    }

    #[test]
    fn threads_step_in_list_order_and_wrap() {
        let rows = vec![row(1, ThreadSection::NeedsYou), row(2, ThreadSection::Active), row(3, ThreadSection::NeedsYou)];
        assert_eq!(step_thread(&rows, Some(1), 1), Some(2));
        assert_eq!(step_thread(&rows, Some(3), 1), Some(1));
        assert_eq!(step_thread(&rows, Some(1), -1), Some(3));
        assert_eq!(step_thread(&rows, None, 1), Some(1));
        assert_eq!(step_thread(&rows, None, -1), Some(3));
        assert_eq!(step_thread(&[], None, 1), None);
        assert_eq!(next_attention(&rows, None), Some(1));
        assert_eq!(next_attention(&rows, Some(1)), Some(3));
        assert_eq!(next_attention(&rows, Some(3)), Some(1));
        assert_eq!(next_attention(&rows, Some(2)), Some(1));
        assert_eq!(next_attention(&rows[1..2], None), None);
    }
}
