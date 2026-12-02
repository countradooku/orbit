//! Terminals: the host's shells and commands, attached over the paired
//! connection. NSH's `Terminal` view draws the lines with the platform's
//! text and owns the keyboard; its emulator here is the core's `VtGrid`,
//! the same `alacritty_terminal` core as the desktop's terminal. A bar of
//! keys a phone's keyboard lacks (Esc, Tab, Ctrl-C and the rest, arrows)
//! sits above the keyboard, and "Watch only" stops sending keys, for
//! observing an agent's terminal without touching it.

use std::cell::Cell;
use std::rc::Rc;

use nsh_base::{
    TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent, TerminalEmulatorFactory, TerminalEvent, TerminalLine, TerminalModes,
    TerminalRun, TerminalSize, TerminalStyle, terminal, theme,
};
use nsh_core::prelude::*;
use orbit_mobile::{GridColor, GridEvent, GridRun, TermKey, TerminalRow, VtGrid};

use crate::store::{Route, Store};
use crate::ui::{caption, section_title, text_button};

/// How many lines a terminal keeps scrolled off.
const SCROLLBACK: usize = 5000;

/// NSH's terminal emulator interface on the core's grid.
struct Grid {
    grid: VtGrid,
    /// The arrows' mode, for the key bar.
    app_cursor: Rc<Cell<bool>>,
}

fn color(color: GridColor) -> TerminalColor {
    match color {
        GridColor::Indexed(i) => TerminalColor::Indexed(i),
        GridColor::Rgb(r, g, b) => TerminalColor::Rgb(r, g, b),
    }
}

fn run(run: GridRun) -> TerminalRun {
    let mut style = TerminalStyle::default();
    style.fg = run.style.fg.map(color);
    style.bg = run.style.bg.map(color);
    style.bold = run.style.bold;
    style.dim = run.style.dim;
    style.italic = run.style.italic;
    style.underline = run.style.underline;
    style.strikethrough = run.style.strikethrough;
    style.inverse = run.style.inverse;
    style.hidden = run.style.hidden;
    TerminalRun::new(run.text, style)
}

impl TerminalEmulator for Grid {
    fn feed(&mut self, bytes: &[u8]) {
        self.grid.feed(bytes);
        self.app_cursor.set(self.grid.modes().0);
    }

    fn resize(&mut self, size: TerminalSize) {
        self.grid.resize(size.cols, size.rows);
    }

    fn line_count(&self) -> usize {
        self.grid.line_count()
    }

    fn line(&self, index: usize) -> TerminalLine {
        TerminalLine::new(self.grid.line(index).into_iter().map(run).collect())
    }

    fn cursor(&self) -> Option<TerminalCursor> {
        self.grid.cursor().map(|(col, row)| {
            let mut cursor = TerminalCursor::default();
            cursor.col = col;
            cursor.row = row;
            cursor
        })
    }

    fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
        self.grid
            .take_events()
            .into_iter()
            .map(|event| match event {
                GridEvent::Title(title) => TerminalEmulatorEvent::Title(title),
                GridEvent::Bell => TerminalEmulatorEvent::Bell,
                GridEvent::Reply(bytes) => TerminalEmulatorEvent::Reply(bytes),
            })
            .collect()
    }

    fn modes(&self) -> TerminalModes {
        let (app_cursor, bracketed) = self.grid.modes();
        let mut modes = TerminalModes::default();
        modes.application_cursor = app_cursor;
        modes.bracketed_paste = bracketed;
        modes
    }
}

/// The host's terminals, and a new one in the thread's folder.
pub fn terminals_view(thread: u64) -> impl IntoElement {
    let store = Store::get();
    let list = signal(Vec::<TerminalRow>::new());
    let error = signal(None::<String>);
    let load = move || {
        let Some(core) = store.core() else { return };
        spawn(async move {
            match core.terminals().await {
                Ok(rows) => {
                    list.set(rows);
                    error.set(None);
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    load();
    // Opened, ended or renamed elsewhere: read the list again.
    effect(move || {
        store.terminals_changed.get();
        load();
    });
    let open_new = move || {
        let Some(core) = store.core() else { return };
        let Some(folder) = core.thread_folder(thread) else {
            store.say("This thread has no folder on the computer to open a terminal in.");
            return;
        };
        spawn(async move {
            match core.open_terminal(folder, 80, 24).await {
                Ok(term) => store.push(Route::Terminal(term)),
                Err(e) => store.say(e.message),
            }
        });
    };
    // A read-only phone watches the computer's terminals; it opens none.
    let read_only = store.core().is_some_and(|core| core.read_only());
    scroll().flex_1().child(
        view()
            .pb_6()
            .child(when(move || !read_only, move || view().px_3().py_2().child(text_button("New terminal", open_new))))
            .child(when(move || error.with(Option::is_some), move || caption(move || error.get().unwrap_or_default()).px_4()))
            .child(section_title("On the computer"))
            .child(when(move || list.with(Vec::is_empty), || caption("No terminals are open.").px_4()))
            .child(each(
                move || list.get(),
                |row: &TerminalRow| format!("{row:?}"),
                move |row, _| {
                    let row = row.get_untracked();
                    let id = row.id;
                    let label = row.label();
                    view()
                        .role(AccessibilityRole::Button)
                        .label(label.clone())
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(move || theme().border)
                        .on_press(move || store.push(Route::Terminal(id)))
                        .child(text(label).text_size(px(15.0)).text_color(move || theme().foreground))
                },
            )),
    )
}

/// The keys a phone's keyboard lacks.
const KEYS: [(&str, TermKey); 10] = [
    ("Esc", TermKey::Escape),
    ("Tab", TermKey::Tab),
    ("^C", TermKey::Ctrl('c')),
    ("^D", TermKey::Ctrl('d')),
    ("^Z", TermKey::Ctrl('z')),
    ("^L", TermKey::Ctrl('l')),
    ("←", TermKey::Left),
    ("↑", TermKey::Up),
    ("↓", TermKey::Down),
    ("→", TermKey::Right),
];

/// One terminal, live.
pub fn terminal_view(term: u64) -> impl IntoElement {
    let store = Store::get();
    // A read-only phone only watches: no typing, pasting or keys, and its
    // screen doesn't resize the computer's terminal.
    let read_only = store.core().is_some_and(|core| core.read_only());
    let watch_only = signal(read_only);
    let app_cursor = Rc::new(Cell::new(false));
    let cursor_mode = app_cursor.clone();
    provide_context(TerminalEmulatorFactory::new(move |size, scrollback| {
        Box::new(Grid { grid: VtGrid::new(size.cols, size.rows, scrollback.max(SCROLLBACK)), app_cursor: app_cursor.clone() })
    }));
    let handle = component_ref::<nsh_base::Terminal>();
    store.attach_terminal(term);
    cleanup(move || store.detach_terminal(term));
    // What the terminal showed before, then its live output.
    if let Some(core) = store.core() {
        spawn(async move {
            match core.terminal_tail(term).await {
                Ok(tail) => {
                    store.terminal_output.update(|out| {
                        let mut all = tail;
                        all.append(out);
                        *out = all;
                    });
                }
                Err(e) => store.say(e.message),
            }
        });
    }
    effect(move || {
        let pending = store.terminal_output.with(|out| !out.is_empty());
        if !pending {
            return;
        }
        let Some(api) = handle.api::<nsh_base::TerminalApi>() else { return };
        let bytes = store.terminal_output.with_untracked(|out| out.clone());
        // Drawn: the next output starts a new batch (this runs once more
        // and finds it empty).
        store.terminal_output.set(Vec::new());
        api.write_bytes(&bytes);
    });
    let send = move |bytes: Vec<u8>| {
        if watch_only.get_untracked() {
            return;
        }
        if let Some(core) = store.core() {
            core.terminal_input(term, bytes);
        }
    };
    view()
        .flex_1()
        .child(
            view()
                .flex_row()
                .items_center()
                .px_3()
                .py_1()
                .gap_2()
                .child(caption(move || if store.terminal_ended.get() { "The program ended." } else { "" }).flex_1())
                .child(
                    when(move || read_only, || caption("Watching: this phone can’t type here."))
                        .otherwise(move || {
                            when(move || watch_only.get(), move || text_button("Type", move || watch_only.set(false)))
                                .otherwise(move || text_button("Watch only", move || watch_only.set(true)))
                        }),
                ),
        )
        .child(
            terminal()
                .component_ref(&handle)
                .accessibility_label("Terminal")
                .flex_1()
                .px_2()
                .bg(move || theme().background)
                .on_data(move |data: &SharedString| send(data.as_bytes().to_vec()))
                .on_resize(move |event: &TerminalEvent| {
                    if let (TerminalEvent::Resize(cols, rows), Some(core)) = (event, store.core()) {
                        core.resize_terminal(term, *cols as u16, *rows as u16);
                    }
                }),
        )
        .child(when(move || !watch_only.get(), move || {
            let cursor_mode = cursor_mode.clone();
            scroll().horizontal().child(
                view().flex_row().gap_1().px_2().py_1().pb_safe_area().bg(move || theme().muted).child(
                    KEYS.map(|(label, key)| {
                        let cursor_mode = cursor_mode.clone();
                        text(label)
                            .role(AccessibilityRole::Button)
                            .label(label)
                            .px_3()
                            .py_2()
                            .rounded(move || theme().radius)
                            .bg(move || theme().background)
                            .font_family(move || theme().font_mono.clone().unwrap_or_else(|| SharedString::from("monospace")))
                            .text_size(px(14.0))
                            .text_color(move || theme().foreground)
                            .on_press(move || send(key.bytes(cursor_mode.get())))
                    }),
                ),
            )
        }))
}
