//! Terminals on the phone: the host's shells and commands, attached over
//! the paired connection, with the same VT core as the desktop's terminal
//! (`alacritty_terminal`), exposed as a grid of styled runs the app draws
//! with the platform's text ([`VtGrid`]).
//!
//! Output arrives on [`OrbitCore::code_updates`] as
//! [`CodeUpdate::TerminalOutput`](crate::CodeUpdate::TerminalOutput); the
//! app feeds it to the terminal's grid. Typing sends bytes back unless the
//! terminal is watched read-only.

use std::cell::RefCell;
use std::rc::Rc;

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor};
use orbit_proto::{Command, Reply, TermId, ThreadId};

use crate::core::OrbitCore;
use crate::model::MobileError;

/// A color as the program set it: one of the 256 indexed colors (0–15 are
/// the theme's) or an exact one. `None` in a style is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridColor {
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GridStyle {
    pub fg: Option<GridColor>,
    pub bg: Option<GridColor>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub inverse: bool,
    pub hidden: bool,
}

/// Text of one style.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GridRun {
    pub text: String,
    pub style: GridStyle,
}

/// What the grid asks of the app after a feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridEvent {
    Title(String),
    Bell,
    /// Bytes to send back to the program (answers to its queries).
    Reply(Vec<u8>),
}

#[derive(Clone)]
struct Listener(Rc<RefCell<Vec<GridEvent>>>);

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let event = match event {
            TermEvent::Title(title) => GridEvent::Title(title),
            TermEvent::ResetTitle => GridEvent::Title(String::new()),
            TermEvent::Bell => GridEvent::Bell,
            TermEvent::PtyWrite(text) => GridEvent::Reply(text.into_bytes()),
            _ => return,
        };
        self.0.borrow_mut().push(event);
    }
}

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// A terminal's screen and scrollback: `alacritty_terminal` fed with the
/// program's bytes, read as lines of styled runs.
pub struct VtGrid {
    term: Term<Listener>,
    processor: Processor,
    events: Rc<RefCell<Vec<GridEvent>>>,
}

fn color(color: Color) -> Option<GridColor> {
    match color {
        Color::Spec(rgb) => Some(GridColor::Rgb(rgb.r, rgb.g, rgb.b)),
        Color::Indexed(i) => Some(GridColor::Indexed(i)),
        Color::Named(named) => {
            let index = named as usize;
            match named {
                // The bright and dim variants of the 16 map to their index.
                _ if index < 16 => Some(GridColor::Indexed(index as u8)),
                NamedColor::DimBlack
                | NamedColor::DimRed
                | NamedColor::DimGreen
                | NamedColor::DimYellow
                | NamedColor::DimBlue
                | NamedColor::DimMagenta
                | NamedColor::DimCyan
                | NamedColor::DimWhite => Some(GridColor::Indexed((index - NamedColor::DimBlack as usize) as u8)),
                _ => None,
            }
        }
    }
}

impl VtGrid {
    /// A grid `cols` × `rows` keeping `scrollback` lines scrolled off.
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Self {
        let events = Rc::new(RefCell::new(Vec::new()));
        let config = Config { scrolling_history: scrollback, ..Config::default() };
        let size = Size { cols: cols.max(1) as usize, rows: rows.max(1) as usize };
        let term = Term::new(config, &size, Listener(events.clone()));
        VtGrid { term, processor: Processor::new(), events }
    }

    /// The program's output.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.processor.advance(&mut self.term, bytes);
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.term.resize(Size { cols: cols.max(1) as usize, rows: rows.max(1) as usize });
    }

    pub fn cols(&self) -> u16 {
        self.term.columns() as u16
    }

    pub fn rows(&self) -> u16 {
        self.term.screen_lines() as u16
    }

    /// The scrollback's lines, then the screen's.
    pub fn line_count(&self) -> usize {
        self.term.grid().history_size() + self.term.screen_lines()
    }

    /// Line `index` of [`Self::line_count`], as runs; trailing blanks left
    /// out.
    pub fn line(&self, index: usize) -> Vec<GridRun> {
        let grid = self.term.grid();
        if index >= self.line_count() {
            return Vec::new();
        }
        let line = Line(index as i32 - grid.history_size() as i32);
        let row = &grid[line];
        let mut runs: Vec<GridRun> = Vec::new();
        for col in 0..self.term.columns() {
            let cell = &row[Column(col)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let style = GridStyle {
                fg: color(cell.fg),
                bg: color(cell.bg),
                bold: cell.flags.contains(Flags::BOLD),
                dim: cell.flags.contains(Flags::DIM),
                italic: cell.flags.contains(Flags::ITALIC),
                underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
                strikethrough: cell.flags.contains(Flags::STRIKEOUT),
                inverse: cell.flags.contains(Flags::INVERSE),
                hidden: cell.flags.contains(Flags::HIDDEN),
            };
            match runs.last_mut() {
                Some(run) if run.style == style => run.text.push(cell.c),
                _ => runs.push(GridRun { text: cell.c.to_string(), style }),
            }
            if let Some(zerowidth) = cell.zerowidth()
                && let Some(run) = runs.last_mut()
            {
                run.text.extend(zerowidth);
            }
        }
        // Blanks at the end of a line are not drawn (unless styled).
        while let Some(run) = runs.last_mut() {
            if run.style.bg.is_some() || run.style.inverse {
                break;
            }
            let trimmed = run.text.trim_end_matches(' ').len();
            if trimmed == 0 {
                runs.pop();
                continue;
            }
            run.text.truncate(trimmed);
            break;
        }
        runs
    }

    /// The text of line `index`.
    pub fn line_text(&self, index: usize) -> String {
        self.line(index).into_iter().map(|r| r.text).collect()
    }

    /// The cursor on the screen (column, row), `None` while hidden.
    pub fn cursor(&self) -> Option<(u16, u16)> {
        if !self.term.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        Some(self.cursor_position())
    }

    pub fn cursor_position(&self) -> (u16, u16) {
        let point = self.term.grid().cursor.point;
        (point.column.0 as u16, point.line.0.max(0) as u16)
    }

    /// The arrows send application-cursor keys; pastes are bracketed.
    pub fn modes(&self) -> (bool, bool) {
        let mode = self.term.mode();
        (mode.contains(TermMode::APP_CURSOR), mode.contains(TermMode::BRACKETED_PASTE))
    }

    /// What happened since the last call (title, bell, replies).
    pub fn take_events(&mut self) -> Vec<GridEvent> {
        std::mem::take(&mut self.events.borrow_mut())
    }
}

/// A terminal on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalRow {
    pub id: u64,
    /// The command it runs; empty for an interactive shell.
    pub command: String,
    pub cwd: String,
    pub running: bool,
    pub exit_code: Option<i32>,
    /// The program in its foreground, when the host said.
    pub process: String,
    /// An agent running in it, by name.
    pub agent: String,
}

impl TerminalRow {
    /// "zsh · ~/src/app", "npm test · exited 1".
    pub fn label(&self) -> String {
        let what = if !self.agent.is_empty() {
            self.agent.clone()
        } else if !self.process.is_empty() {
            self.process.clone()
        } else if self.command.is_empty() {
            "Shell".to_owned()
        } else {
            self.command.clone()
        };
        match (self.running, self.exit_code) {
            (true, _) => format!("{what} · {}", self.cwd),
            (false, Some(code)) => format!("{what} · exited {code}"),
            (false, None) => format!("{what} · ended"),
        }
    }
}

/// The key the accessory bar's keys send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermKey {
    Escape,
    Tab,
    Up,
    Down,
    Left,
    Right,
    /// Ctrl with a letter (`c` for Ctrl-C).
    Ctrl(char),
}

impl TermKey {
    /// The bytes for this key, in application-cursor mode or not.
    pub fn bytes(self, app_cursor: bool) -> Vec<u8> {
        let arrow = |c: u8| if app_cursor { vec![0x1b, b'O', c] } else { vec![0x1b, b'[', c] };
        match self {
            TermKey::Escape => vec![0x1b],
            TermKey::Tab => vec![b'\t'],
            TermKey::Up => arrow(b'A'),
            TermKey::Down => arrow(b'B'),
            TermKey::Right => arrow(b'C'),
            TermKey::Left => arrow(b'D'),
            TermKey::Ctrl(c) => {
                let c = c.to_ascii_lowercase();
                if c.is_ascii_lowercase() { vec![c as u8 - b'a' + 1] } else { Vec::new() }
            }
        }
    }
}

impl OrbitCore {
    /// The host's terminals, newest first.
    pub async fn terminals(&self) -> Result<Vec<TerminalRow>, MobileError> {
        let list = match self.inner.ask(Command::ListTerminals).await? {
            Reply::Terminals(list) => list,
            _ => return Err(MobileError::host("The computer answered something else.")),
        };
        let shared = self.inner.lock();
        let state = &shared.view.state;
        let mut rows: Vec<TerminalRow> = list
            .into_iter()
            .map(|t| TerminalRow {
                id: t.id.0,
                process: state.terminal_processes.get(&t.id).cloned().unwrap_or_default(),
                agent: state.terminal_agents.get(&t.id).map(|a| if a.agent.is_empty() { "Agent".to_owned() } else { a.agent.clone() }).unwrap_or_default(),
                command: t.command,
                cwd: t.cwd,
                running: t.running,
                exit_code: t.exit_code,
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.id));
        Ok(rows)
    }

    /// Where a thread's terminal starts: its worktree, else its project's
    /// folder.
    pub fn thread_folder(&self, thread: u64) -> Option<String> {
        let shared = self.inner.lock();
        let state = &shared.view.state;
        let record = state.threads.get(&ThreadId(thread))?;
        record.workspace.worktree.clone().or_else(|| {
            let project = record.project?;
            state.projects.iter().find(|p| p.id == project).map(|p| p.path.clone())
        })
    }

    /// Opens a shell on the host in `cwd`, sized `cols` × `rows`.
    pub async fn open_terminal(&self, cwd: String, cols: u16, rows: u16) -> Result<u64, MobileError> {
        match self.inner.ask(Command::OpenTerminal { cwd, cols, rows }).await? {
            Reply::Terminal(id) => Ok(id.0),
            _ => Err(MobileError::host("The computer answered something else.")),
        }
    }

    /// What a terminal showed so far (its recent output), to feed a fresh
    /// grid before its live output.
    pub async fn terminal_tail(&self, term: u64) -> Result<Vec<u8>, MobileError> {
        match self.inner.ask(Command::ReadTerminal { term: TermId(term), max_bytes: 256 * 1024 }).await? {
            Reply::TerminalTail { data, .. } => Ok(data),
            Reply::Bytes(data) => Ok(data),
            _ => Err(MobileError::host("The computer answered something else.")),
        }
    }

    /// The computer lets this phone read and triage only: its terminals
    /// can be watched, never typed or pasted into, resized or closed.
    pub fn read_only(&self) -> bool {
        self.inner.lock().view.state.read_only
    }

    /// Sends typed bytes to a terminal; nothing on a read-only phone.
    pub fn terminal_input(&self, term: u64, data: Vec<u8>) {
        if self.read_only() {
            return;
        }
        self.inner.send_command(Command::TerminalInput { term: TermId(term), data }, "Couldn’t type in the terminal");
    }

    /// Tells the host the terminal's new size.
    pub fn resize_terminal(&self, term: u64, cols: u16, rows: u16) {
        // A watching screen never resizes the owner's terminal.
        if self.read_only() {
            return;
        }
        self.inner.send_command(Command::ResizeTerminal { term: TermId(term), cols, rows }, "");
    }

    /// Ends a terminal on the host.
    pub fn close_terminal(&self, term: u64) {
        if self.read_only() {
            return;
        }
        self.inner.send_command(Command::CloseTerminal { term: TermId(term) }, "Couldn’t close the terminal");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_reads_styled_lines_and_scrollback() {
        let mut grid = VtGrid::new(10, 2, 100);
        grid.feed(b"one\r\n\x1b[1;31mred\x1b[0m two\r\nthree");
        assert_eq!(grid.line_count(), 3);
        assert_eq!(grid.line_text(0), "one");
        let runs = grid.line(1);
        assert_eq!(runs[0].text, "red");
        assert!(runs[0].style.bold);
        assert_eq!(runs[0].style.fg, Some(GridColor::Indexed(1)));
        assert_eq!(runs[1].text, " two");
        assert_eq!(grid.line_text(2), "three");
        assert_eq!(grid.cursor(), Some((5, 1)));
        grid.resize(20, 3);
        assert_eq!((grid.cols(), grid.rows()), (20, 3));
    }

    #[test]
    fn titles_bells_and_replies_reach_the_app() {
        let mut grid = VtGrid::new(10, 2, 10);
        grid.feed(b"\x1b]0;build\x07\x07\x1b[6n");
        let events = grid.take_events();
        assert!(events.contains(&GridEvent::Title("build".into())));
        assert!(events.contains(&GridEvent::Bell));
        assert!(events.contains(&GridEvent::Reply(b"\x1b[1;1R".to_vec())));
        grid.feed(b"\x1b[?1h");
        assert_eq!(grid.modes(), (true, false));
    }

    #[test]
    fn the_accessory_keys_send_their_bytes() {
        assert_eq!(TermKey::Escape.bytes(false), vec![0x1b]);
        assert_eq!(TermKey::Up.bytes(false), b"\x1b[A".to_vec());
        assert_eq!(TermKey::Up.bytes(true), b"\x1bOA".to_vec());
        assert_eq!(TermKey::Ctrl('c').bytes(false), vec![3]);
        assert_eq!(TermKey::Tab.bytes(false), vec![b'\t']);
    }
}
