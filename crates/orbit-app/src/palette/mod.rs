//! The command palette (`mod-k`): threads, commands, settings, projects and
//! searches in one field.
//!
//! **Modes**, chosen by the query's first character:
//!
//! * **Search everything** (no prefix). Empty: the threads that need you,
//!   then the threads you return to (ranked by how lately you opened them,
//!   how often you pick them here and how lately they changed), a few
//!   commands and the searches. Typing ranks threads by how well they
//!   match, nudged by what they need from you, recency and frequency; then
//!   commands, settings, projects, and the searches for the same words. The
//!   row last picked for a query comes first the next time it is typed.
//! * **`>` Commands only**, each with its key binding.
//! * **`#` Messages**: full-text search across every thread's messages, run
//!   by the engine. Opening a hit jumps to the message, the match
//!   highlighted in the find bar.
//! * **`@` Files** of the open thread's workspace (else a project) by name.
//! * **`%` Contents**: the text of those files (`mod-shift-f`).
//!
//! **Submenus**: Change theme, New thread in…, Projects and each project's
//! actions. Backspace or Escape on an empty query goes back up.
//!
//! Escape clears the query (from any mode back to the top), then closes the
//! palette. The letters a query matched are highlighted, and a row found by
//! a keyword, its project or its branch says so in its muted context.

mod commands;
mod rank;
mod rows;
mod search;
pub mod settings;

pub use rank::PaletteMemory;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::command::{Command as Palette, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::state::ClientState;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::shell::{Route, Workspace};
use crate::thread::display_title;
use crate::ui::{self, Attention, Glyph, StatusGlyph};
use rank::Match;
use rows::Text;

/// A submenu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Themes,
    NewThreadIn,
    Projects,
    Project(ProjectId),
}

impl Page {
    fn title(self, state: &ClientState) -> SharedString {
        match self {
            Page::Themes => "Change theme".into(),
            Page::NewThreadIn => "New thread in…".into(),
            Page::Projects => "Projects".into(),
            Page::Project(id) => state.projects.iter().find(|p| p.id == id).map_or("Project".into(), |p| p.name.clone().into()),
        }
    }
}

/// What the top level searches, by the query's first character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    All,
    Commands,
    Messages,
    Files,
    Contents,
    /// A folder path (`/`, `~`, `./`, `../`, a drive): browse to a folder
    /// and add it as a project.
    Paths,
}

/// Whether `query` is a typed folder path rather than a search.
fn is_path(query: &str) -> bool {
    let mut chars = query.chars();
    let drive = matches!((chars.next(), chars.next(), chars.next()), (Some(d), Some(':'), Some('\\' | '/')) if d.is_ascii_alphabetic());
    query.starts_with('/') || query.starts_with('~') || query.starts_with("./") || query.starts_with("../") || (cfg!(windows) && drive)
}

impl Mode {
    /// The mode `query` asks for, and the query without its prefix.
    fn of(query: &str) -> (Self, &str) {
        if is_path(query) {
            return (Mode::Paths, query);
        }
        let mode = match query.chars().next() {
            Some('>') => Mode::Commands,
            Some('#') => Mode::Messages,
            Some('@') => Mode::Files,
            Some('%') => Mode::Contents,
            _ => Mode::All,
        };
        let rest = if mode == Mode::All { query } else { &query[1..] };
        (mode, rest.trim())
    }
}

type Run = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// What confirming a row does.
#[derive(Clone)]
pub enum Target {
    Thread(ThreadId),
    /// A message a `#` search found: open the thread there.
    Message { thread: ThreadId, item: ItemId, query: String },
    NewThreadIn(ProjectId),
    Action(Rc<dyn Fn() -> Box<dyn Action>>),
    /// Replace the query: another mode, carrying what was typed.
    Mode(String),
    /// `@` or `%` over one project's files.
    ModeIn(&'static str, ProjectId),
    Page(Page),
    Run(Run),
    /// A file of the search root: in the thread's viewer, or with `folder`
    /// in the editor.
    File { path: String, line: Option<u32>, folder: Option<PathBuf> },
    /// A theme family, by key: used for every mode it has; or one of its
    /// variants, by name: used for its own mode.
    Theme { family: SharedString, variant: Option<SharedString> },
    Setting(settings::Entry),
}

/// One row: what it shows, what it does, and the key the palette remembers
/// picks of it by.
pub struct Row {
    item: CommandItem,
    target: Target,
    key: Option<String>,
}

type Groups = Vec<(SharedString, Vec<Row>)>;

/// What a rendered row does, and its memory key.
type RowTarget = (Target, Option<String>);

/// What building rows reads.
pub struct Ctx<'a> {
    state: &'a ClientState,
    app: &'a Entity<AppState>,
    /// The open thread.
    thread: Option<&'a Thread>,
    /// Threads opened in this window, least recent first.
    history: &'a [ThreadId],
    memory: &'a PaletteMemory,
    now: u64,
    /// The stored appearance shows dark (a theme previewed from the list
    /// does not move what is marked in use).
    dark: bool,
}

/// Where `@` and `%` look.
#[derive(Clone, PartialEq)]
struct Root {
    root: WorkspaceRoot,
    /// Files open in the editor, from this folder; `None`: in the open
    /// thread's file viewer.
    folder: Option<PathBuf>,
    name: String,
}

/// One opening of the palette.
struct Session {
    workspace: WeakEntity<Workspace>,
    app: Entity<AppState>,
    state: Entity<CommandState>,
    /// Open submenus, innermost last.
    pages: RefCell<Vec<Page>>,
    /// What each row does, by group and row, as last rendered.
    targets: RefCell<Vec<Vec<RowTarget>>>,
    messages: Rc<RefCell<search::Slot<Vec<SearchHit>>>>,
    files: Rc<RefCell<search::Slot<Vec<FileMatch>>>>,
    contents: Rc<RefCell<search::Slot<ContentResults>>>,
    paths: Rc<RefCell<search::Slot<PathCompletion>>>,
    /// The project `@` and `%` look in, when picked from its submenu.
    project: Cell<Option<ProjectId>>,
    /// The palette's Escape went up a level: the dialog stays open.
    stay_open: Cell<bool>,
    first: Cell<bool>,
    initial: &'static str,
}

pub fn open(workspace: Entity<Workspace>, initial: &'static str, window: &mut Window, cx: &mut App) {
    // Opened from the workspace's own action handlers, while it is being
    // updated: read it once that update is over.
    window.defer(cx, move |window, cx| open_now(workspace, initial, None, window, cx));
}

/// Opens the palette on its theme list (Change theme, mod+alt+a).
pub fn open_themes(workspace: Entity<Workspace>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| open_now(workspace, "", Some(Page::Themes), window, cx));
}

/// Cycle appearance (mod+alt+shift+a): System, then Light, then Dark, with
/// a short notice of where it landed.
pub fn cycle_appearance(window: &mut Window, cx: &mut App) {
    let next = next_mode(crate::settings::get(cx).appearance.mode);
    crate::settings::update(cx, |s| s.appearance.mode = next);
    let text = match next {
        ColorMode::System => "Appearance: match the system",
        ColorMode::Light => "Appearance: light",
        ColorMode::Dark => "Appearance: dark",
    };
    window.push_notification(gpui_kit::component::notification::Notification::info(text).autohide(true), cx);
}

/// The mode after `mode` in the cycle.
fn next_mode(mode: ColorMode) -> ColorMode {
    match mode {
        ColorMode::System => ColorMode::Light,
        ColorMode::Light => ColorMode::Dark,
        ColorMode::Dark => ColorMode::System,
    }
}

fn open_now(workspace: Entity<Workspace>, initial: &'static str, page: Option<Page>, window: &mut Window, cx: &mut App) {
    // Settings rows come from the pages as they are now.
    crate::settings::refresh_index(cx);
    let state = cx.new(|cx| CommandState::new(window, cx));
    crate::voice::register_field(crate::voice::Field::command(&state), cx);
    let app = workspace.read(cx).app().clone();
    let session = Rc::new(Session {
        workspace: workspace.downgrade(),
        app,
        state,
        pages: RefCell::new(page.into_iter().collect()),
        targets: RefCell::default(),
        messages: Rc::default(),
        files: Rc::default(),
        contents: Rc::default(),
        paths: Rc::default(),
        project: Cell::new(None),
        stay_open: Cell::new(false),
        first: Cell::new(true),
        initial,
    });
    let width = window.rem_size() * 40.;
    ui::open_dialog(window, cx, move |dialog, _, _| {
        let (content, cancel) = (session.clone(), session.clone());
        dialog
            .close_button(false)
            .p_0()
            .w(width)
            .on_cancel(move |_, _, _| !cancel.stay_open.replace(false))
            // A theme previewed from the list goes away with the palette.
            .on_close(|_, _, cx| crate::theme::end_preview(cx))
            .content(move |el, window, cx| el.child(render(&content, window, cx)))
    });
}

fn render(session: &Rc<Session>, window: &mut Window, cx: &mut App) -> AnyElement {
    if session.first.replace(false) {
        let (state, initial) = (session.state.clone(), session.initial);
        window.defer(cx, move |window, cx| {
            state.update(cx, |state, cx| {
                state.set_query(initial, window, cx);
                state.focus(window, cx);
            });
        });
    }
    let query = session.state.read(cx).query(cx).to_string();
    let page = session.pages.borrow().last().copied();
    let groups = build(session, page, &query, cx);
    *session.targets.borrow_mut() =
        groups.iter().map(|(_, rows)| rows.iter().map(|r| (r.target.clone(), r.key.clone())).collect()).collect();
    let placeholder = placeholder(session, page, &query, cx);
    let mut palette = Palette::new(&session.state).bordered(false).filterable(false).placeholder(placeholder).max_h(rems(28.));
    for (label, rows) in groups {
        palette = palette.group(CommandGroup::new().label(label).items(rows.into_iter().map(|r| r.item)));
    }
    if let Some(page) = page {
        let (back, title) = (session.clone(), page.title(session.app.read(cx).state()));
        palette = palette.header(move |_, _, cx| {
            let back = back.clone();
            h_flex()
                .px_2()
                .pt_2()
                .gap_1()
                .child(
                    Button::new("palette-back")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ChevronLeft)
                        .tooltip("Back (Backspace)")
                        .on_click(move |_, window, cx| pop(&back, window, cx)),
                )
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(cx.theme().foreground).child(title.clone()))
        });
    }
    let (empty, on_query, cancel, confirm, footer, keys, select) =
        (session.clone(), session.clone(), session.clone(), session.clone(), session.clone(), session.clone(), session.clone());
    let palette = palette
        .empty(move |state, _, cx| {
            let text = empty_text(&empty, &state.query(cx), cx);
            div().py_6().px_4().text_sm().text_center().text_color(cx.theme().muted_foreground).child(text)
        })
        .on_query(move |query, window, cx| {
            start_search(&on_query, query, window, cx);
            window.refresh();
        })
        .on_cancel(move |window, cx| {
            // Called with an empty query only (Escape clears one first).
            // It runs inside the field's own update: go up once that is over.
            if !cancel.pages.borrow().is_empty() {
                cancel.stay_open.set(true);
                let session = cancel.clone();
                window.defer(cx, move |window, cx| pop(&session, window, cx));
            }
        })
        .on_confirm(move |ix, window, cx| confirm_row(&confirm, ix, window, cx))
        .on_select(move |ix, _, cx| preview_row(&select, ix, cx))
        .footer(move |state, _, cx| render_footer(&footer, state, cx));
    div()
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            // The field lets Backspace through only when there is nothing
            // before the cursor.
            let stroke = &event.keystroke;
            let plain = !stroke.modifiers.modified();
            if plain && stroke.key == "backspace" && !keys.pages.borrow().is_empty() && keys.state.read(cx).query(cx).is_empty() {
                cx.stop_propagation();
                pop(&keys, window, cx);
            }
        })
        .child(palette)
        .into_any_element()
}

/// The highlighted row changed: a theme shows itself in every window
/// until the highlight moves on, the list closes or one is picked.
fn preview_row(session: &Rc<Session>, ix: IndexPath, cx: &mut App) {
    let target = session.targets.borrow().get(ix.section).and_then(|s| s.get(ix.row)).map(|(t, _)| t.clone());
    match target {
        Some(Target::Theme { family, variant }) => {
            let Some(family) = crate::settings::themes::family::families(cx).into_iter().find(|f| f.key == family) else { return };
            let preview = match variant.and_then(|name| family.variants.iter().find(|v| *v.name() == name)) {
                Some(variant) => crate::theme::Preview::of(variant.theme.clone()),
                None => crate::settings::themes::family_preview(&family, cx),
            };
            crate::theme::preview(preview, cx);
        }
        _ => crate::theme::end_preview(cx),
    }
}

/// Leaves the innermost submenu.
fn pop(session: &Rc<Session>, window: &mut Window, cx: &mut App) {
    crate::theme::end_preview(cx);
    session.pages.borrow_mut().pop();
    session.state.update(cx, |state, cx| state.set_query("", window, cx));
    window.refresh();
}

fn confirm_row(session: &Rc<Session>, ix: IndexPath, window: &mut Window, cx: &mut App) {
    let Some((target, key)) = session.targets.borrow().get(ix.section).and_then(|s| s.get(ix.row)).cloned() else { return };
    // A submenu's query is not the top level's: remember the pick, not
    // which row that query picked (it would replace the top level's).
    let query = if session.pages.borrow().is_empty() { session.state.read(cx).query(cx).to_string() } else { String::new() };
    if let Some(key) = key {
        let now = now_ms();
        crate::prefs::update(cx, |prefs| prefs.palette.record(&query, &key, now));
    }
    let state = session.state.clone();
    match target {
        Target::Mode(query) => {
            window.defer(cx, move |window, cx| state.update(cx, |s, cx| s.set_query(query, window, cx)));
        }
        Target::ModeIn(prefix, project) => {
            session.project.set(Some(project));
            *session.files.borrow_mut() = search::Slot::default();
            *session.contents.borrow_mut() = search::Slot::default();
            session.pages.borrow_mut().clear();
            window.defer(cx, move |window, cx| state.update(cx, |s, cx| s.set_query(prefix, window, cx)));
        }
        Target::Page(page) => {
            session.pages.borrow_mut().push(page);
            window.defer(cx, move |window, cx| {
                state.update(cx, |s, cx| s.set_query("", window, cx));
                window.refresh();
            });
        }
        target => {
            window.close_dialog(cx);
            let workspace = session.workspace.clone();
            window.defer(cx, move |window, cx| act(workspace, target, window, cx));
        }
    }
}

/// Does what a row stands for, once the palette has closed.
fn act(workspace: WeakEntity<Workspace>, target: Target, window: &mut Window, cx: &mut App) {
    match target {
        Target::Thread(id) => {
            let _ = workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(id), window, cx));
        }
        Target::Message { thread, item, query } => {
            let _ = workspace.update(cx, |ws, cx| {
                ws.navigate(Route::Thread(thread), window, cx);
                // After the composer takes focus (navigate defers that), so
                // the find bar keeps it and Enter walks the matches.
                if let Some(view) = ws.current_thread_view().cloned() {
                    window.defer(cx, move |window, cx| view.update(cx, |view, cx| view.jump_to_match(item, query, window, cx)));
                }
            });
        }
        Target::NewThreadIn(project) => window.dispatch_action(Box::new(crate::sidebar::NewThreadIn { project: project.0 }), cx),
        Target::Action(build) => window.dispatch_action(build(), cx),
        Target::Run(run) => {
            let _ = workspace.update(cx, |ws, cx| run(ws, window, cx));
        }
        Target::File { path, line, folder: Some(folder) } => crate::files::editor::open_file(&folder.join(path), line, cx),
        Target::File { path, line, folder: None } => {
            let _ = workspace.update(cx, |ws, cx| {
                if let Some(view) = ws.current_thread_view().cloned() {
                    view.update(cx, |view, cx| view.open_file(&path, line, window, cx));
                }
            });
        }
        Target::Theme { family, variant } => commands::apply_theme(&family, variant.as_ref(), window, cx),
        Target::Setting(entry) => settings::open(&entry, window, cx),
        Target::Mode(_) | Target::ModeIn(..) | Target::Page(_) => {}
    }
}

// ── Searches ─────────────────────────────────────────────────────────────

/// At least this many characters before a text search goes out.
const MIN_TEXT_QUERY: usize = 2;

fn start_search(session: &Rc<Session>, query: &str, window: &mut Window, cx: &mut App) {
    let (mode, rest) = Mode::of(query);
    if !session.pages.borrow().is_empty() {
        return;
    }
    let long_enough = rest.chars().count() >= MIN_TEXT_QUERY;
    match mode {
        Mode::Messages => {
            let command = long_enough.then(|| Command::Search { query: rest.to_owned(), limit: 40 });
            search::run(search::Fields { app: &session.app, state: &session.state }, &session.messages, rest, command, search::read_hits, window, cx);
        }
        Mode::Files => {
            let (path, _) = split_line(rest);
            let command = search_root(session, cx).filter(|_| !path.is_empty()).map(|root| Command::SearchFiles {
                thread: match root.root {
                    WorkspaceRoot::Thread(t) => Some(t),
                    WorkspaceRoot::Project(_) => None,
                },
                project: match root.root {
                    WorkspaceRoot::Project(p) => Some(p),
                    WorkspaceRoot::Thread(_) => None,
                },
                query: path.to_owned(),
                limit: 60,
            });
            search::run(search::Fields { app: &session.app, state: &session.state }, &session.files, path, command, search::read_files, window, cx);
        }
        Mode::Contents => {
            let command = search_root(session, cx).filter(|_| long_enough).map(|root| {
                Command::Workspace(WorkspaceCommand::SearchContents { root: root.root, query: rest.to_owned(), limit: 200 })
            });
            search::run(search::Fields { app: &session.app, state: &session.state }, &session.contents, rest, command, search::read_contents, window, cx);
        }
        Mode::Paths => {
            let project = search_root(session, cx).and_then(|root| match root.root {
                WorkspaceRoot::Project(p) => Some(p),
                WorkspaceRoot::Thread(t) => session.app.read(cx).state().threads.get(&t).and_then(|t| t.project),
            });
            let command = Some(Command::Workspace(WorkspaceCommand::CompletePath { input: rest.to_owned(), project }));
            search::run(search::Fields { app: &session.app, state: &session.state }, &session.paths, rest, command, search::read_paths, window, cx);
        }
        Mode::All | Mode::Commands => session.state.update(cx, |s, cx| s.set_loading(false, window, cx)),
    }
}

/// Where `@` and `%` look: the project picked from its submenu, else the
/// open thread's workspace, else the home screen's project (or the first
/// project).
fn search_root(session: &Session, cx: &App) -> Option<Root> {
    let workspace = session.workspace.upgrade()?;
    let ws = workspace.read(cx);
    let state = ws.app().read(cx).state();
    let of_project =
        |p: &Project| Root { root: WorkspaceRoot::Project(p.id), folder: Some(PathBuf::from(&p.path)), name: p.name.clone() };
    if let Some(id) = session.project.get() {
        return state.projects.iter().find(|p| p.id == id).map(of_project);
    }
    if let Route::Thread(id) = ws.route()
        && let Some(thread) = state.threads.get(id)
    {
        let project = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p));
        let name = project.map_or_else(|| display_title(thread).to_owned(), |p| p.name.clone());
        return Some(Root { root: WorkspaceRoot::Thread(*id), folder: None, name });
    }
    // Outside a thread, the project the home screen works in (picked there,
    // else the one used last), as the rest of the window does.
    let current = ws.home().read(cx).project(cx);
    current.and_then(|id| state.projects.iter().find(|p| p.id == id)).or(state.projects.first()).map(of_project)
}

/// `src/main.rs:42` → the path and the line.
fn split_line(query: &str) -> (&str, Option<u32>) {
    match query.rsplit_once(':') {
        Some((path, line)) if !path.is_empty() && !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) => {
            (path, line.parse().ok())
        }
        _ => (query, None),
    }
}

// ── Rows ─────────────────────────────────────────────────────────────────

fn build(session: &Session, page: Option<Page>, query: &str, cx: &App) -> Groups {
    let Some(workspace) = session.workspace.upgrade() else { return Vec::new() };
    let ws = workspace.read(cx);
    let state = ws.app().read(cx).state();
    let memory = &crate::prefs::get(cx).palette;
    let thread = match ws.route() {
        Route::Thread(id) => state.threads.get(id),
        _ => None,
    };
    let ctx = Ctx {
        state,
        app: ws.app(),
        thread,
        history: ws.history(),
        memory,
        now: now_ms(),
        dark: crate::theme::stored_dark(cx),
    };
    let mut groups = match page {
        Some(page) => commands::page_groups(page, query.trim(), &ctx, cx),
        None => match Mode::of(query) {
            (Mode::All, "") => home_groups(&ctx),
            (Mode::All, q) => search_groups(&ctx, q, cx),
            (Mode::Commands, q) => vec![("Commands".into(), command_rows(&ctx, q, usize::MAX, cx))],
            (Mode::Messages, q) => message_groups(session, &ctx, q),
            (Mode::Files, q) => file_groups(session, q, cx),
            (Mode::Contents, q) => content_groups(session, q, cx),
            (Mode::Paths, q) => path_groups(session, q),
        },
    };
    groups.retain(|(_, rows)| !rows.is_empty());
    if let Some(key) = memory.last_pick(query) {
        promote(&mut groups, key);
    }
    groups
}

/// Moves the row remembered for this query to the top.
fn promote(groups: &mut Groups, key: &str) {
    let found = groups.iter().enumerate().find_map(|(g, (_, rows))| rows.iter().position(|r| r.key.as_deref() == Some(key)).map(|r| (g, r)));
    let Some((g, r)) = found else { return };
    let row = groups[g].1.remove(r);
    groups[g].1.insert(0, row);
    let group = groups.remove(g);
    groups.insert(0, group);
}

fn thread_key(id: ThreadId) -> String {
    format!("t:{}", id.0)
}

/// Whether a thread belongs in Needs you, as the sidebar sorts it: a
/// request, a usage limit, or a failure the user has not seen yet (a seen
/// one is ready again).
fn needs_you(thread: &Thread) -> bool {
    match Attention::of(thread) {
        Attention::Waiting | Attention::RateLimited => true,
        Attention::Failed => thread.unread,
        Attention::Working | Attention::Unread | Attention::Idle => false,
    }
}

/// How much a thread's state lifts it in results.
fn attention_boost(thread: &Thread) -> i32 {
    match Attention::of(thread) {
        Attention::Waiting => 30,
        Attention::Failed if !thread.unread => 0,
        Attention::Failed | Attention::RateLimited => 20,
        Attention::Unread => 12,
        Attention::Working => 6,
        Attention::Idle => 0,
    }
}

/// How much opening a thread lately in this window lifts it, most for the
/// last one.
fn opened_boost(ctx: &Ctx, id: ThreadId, weight: i32) -> i32 {
    ctx.history.iter().rev().position(|h| *h == id).map_or(0, |ix| weight * (10 - ix.min(10) as i32) / 10)
}

/// How much recent activity lifts a thread.
fn activity_boost(ctx: &Ctx, thread: &Thread) -> i32 {
    const HOUR: u64 = 60 * 60 * 1000;
    match ctx.now.saturating_sub(thread.updated_ms) {
        a if a < HOUR => 12,
        a if a < 24 * HOUR => 8,
        a if a < 7 * 24 * HOUR => 4,
        _ => 0,
    }
}

/// Nothing typed: what needs you, the threads you return to, a few
/// commands and the searches.
fn home_groups(ctx: &Ctx) -> Groups {
    let mut groups: Groups = Vec::new();
    // The sidebar's Needs you: a question or approval, a usage limit or an
    // unseen failure; questions first.
    let mut needs: Vec<&Thread> = ctx
        .state
        .threads
        .values()
        .filter(|t| !t.archived && !t.side && t.settled_ms.is_none() && t.snoozed_until.is_none() && needs_you(t))
        .collect();
    needs.sort_by_key(|t| (std::cmp::Reverse(attention_boost(t)), std::cmp::Reverse(t.updated_ms)));
    needs.truncate(5);
    groups.push(("Needs you".into(), needs.iter().map(|t| thread_row(ctx, t, None, None)).collect()));
    // Recency (opened here lately, changed lately) plus frequency (picked
    // here often).
    let mut recent: Vec<(i32, &Thread)> = ctx
        .state
        .threads
        .values()
        .filter(|t| !t.archived && !t.side && t.settled_ms.is_none() && !needs.iter().any(|n| n.id == t.id))
        .map(|t| (opened_boost(ctx, t.id, 30) + activity_boost(ctx, t) + ctx.memory.frecency(&thread_key(t.id), ctx.now), t))
        .collect();
    recent.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.updated_ms.cmp(&a.1.updated_ms)));
    groups.push(("Recent threads".into(), recent.into_iter().take(6).map(|(_, t)| thread_row(ctx, t, None, None)).collect()));
    // The commands picked most, else the everyday ones.
    let defs = commands::all(ctx);
    let mut picked: Vec<(i32, &commands::Def)> = defs
        .iter()
        .filter(|d| !matches!(d.target, Target::Mode(_)))
        .map(|d| (ctx.memory.frecency(&d.key(), ctx.now), d))
        .filter(|(f, _)| *f > 0)
        .collect();
    picked.sort_by_key(|(f, _)| std::cmp::Reverse(*f));
    let mut rows: Vec<Row> = picked.into_iter().take(3).map(|(_, d)| d.row(None)).collect();
    if rows.is_empty() {
        let usual = ["New thread", "Inbox", "Next thread that needs you"];
        rows = defs.iter().filter(|d| usual.contains(&d.label.as_ref())).map(|d| d.row(None)).collect();
    }
    groups.push(("Commands".into(), rows));
    let modes = ["Search messages", "Go to file", "Search project contents"];
    let mut search: Vec<Row> = vec![mode_row("All commands", Lucide::Command, ">", ">".into())];
    search.extend(defs.iter().filter(|d| modes.contains(&d.label.as_ref())).map(|d| d.row(None)));
    groups.push(("Search".into(), search));
    groups
}

/// A row that switches to another mode with `query`.
fn mode_row(label: impl Into<SharedString>, icon: impl Into<Icon>, prefix: &'static str, query: String) -> Row {
    let label = Text::plain(label);
    let icon: Icon = icon.into();
    let item = CommandItem::new().label(label.text.clone()).child(move |_, cx| {
        rows::row(icon.clone().size_4().into_any_element(), &label, None, Some(ui::keycap(prefix)), cx)
    });
    Row { item, target: Target::Mode(query), key: None }
}

/// Something typed, no prefix: threads, commands, settings, projects and
/// the searches for the same words.
fn search_groups(ctx: &Ctx, q: &str, cx: &App) -> Groups {
    let mut groups: Groups = Vec::new();
    let mut threads: Vec<(i32, &Thread, Option<Match>, Option<Text>)> = ctx
        .state
        .threads
        .values()
        // Side chats live in their parent's panel, never in lists.
        .filter(|t| !t.side)
        .filter_map(|t| {
            let project = t.project.and_then(|p| ctx.state.projects.iter().find(|x| x.id == p));
            let by_title = rank::find(q, display_title(t));
            let by_project = project.and_then(|p| rank::find(q, &p.name).map(|m| (Match { score: m.score - 25, ..m }, p.name.as_str())));
            let by_branch =
                t.workspace.branch.as_deref().and_then(|b| rank::find(q, b).map(|m| (Match { score: m.score - 20, ..m }, b)));
            let best_other = [by_project, by_branch].into_iter().flatten().max_by_key(|(m, _)| m.score);
            let (base, title, reason) = match (by_title, best_other) {
                (Some(title), Some((other, _))) if title.score >= other.score => (title.score, Some(title), None),
                (Some(title), None) => (title.score, Some(title), None),
                (_, Some((other, text))) => (other.score, None, Some(Text::matched(text.to_owned(), Some(&other)))),
                (None, None) => return None,
            };
            let archived = if t.archived { -30 } else { 0 };
            let score =
                base + attention_boost(t) + opened_boost(ctx, t.id, 10) + ctx.memory.frecency(&thread_key(t.id), ctx.now) + archived;
            Some((score, t, title, reason))
        })
        .collect();
    threads.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.updated_ms.cmp(&a.1.updated_ms)));
    groups.push((
        "Threads".into(),
        threads.into_iter().take(20).map(|(_, t, title, reason)| thread_row(ctx, t, title.as_ref(), reason)).collect(),
    ));
    groups.push(("Commands".into(), command_rows(ctx, q, 6, cx)));
    groups.push(("Settings".into(), setting_rows(q, cx)));
    let projects: Vec<Row> = ctx
        .state
        .projects
        .iter()
        .filter_map(|p| rank::find(q, &p.name).map(|m| (m, p)))
        .map(|(m, p)| {
            let (name, seed, id) = (p.name.clone(), p.id.0, p.id);
            let label = Text { text: format!("New thread in {name}").into(), ranges: shift(&m.ranges, "New thread in ".len()) };
            let item = CommandItem::new().label(label.text.clone()).child(move |_, cx| {
                rows::row(ui::Monogram::new(name.clone(), seed).into_any_element(), &label, None, None, cx)
            });
            Row { item, target: Target::NewThreadIn(id), key: Some(format!("n:{}", id.0)) }
        })
        .collect();
    groups.push(("Projects".into(), projects));
    let typed = q.to_owned();
    groups.push((
        "Search".into(),
        vec![
            mode_row(format!("Search messages for “{typed}”"), Lucide::ScanSearch, "#", format!("#{typed}")),
            mode_row(format!("Go to a file named “{typed}”"), Lucide::FileSearch, "@", format!("@{typed}")),
            mode_row(format!("Search project contents for “{typed}”"), Lucide::SearchCode, "%", format!("%{typed}")),
        ],
    ));
    groups
}

fn shift(ranges: &[std::ops::Range<usize>], by: usize) -> Vec<std::ops::Range<usize>> {
    ranges.iter().map(|r| r.start + by..r.end + by).collect()
}

/// Commands that match `q`, best first (all, in order, for an empty one).
fn command_rows(ctx: &Ctx, q: &str, limit: usize, cx: &App) -> Vec<Row> {
    let mut defs = commands::all(ctx);
    defs.extend(commands::editor_commands(ctx, cx));
    defs.extend(commands::plugin_commands(cx));
    let mut found: Vec<(i32, usize, commands::Def, commands::Found)> = defs
        .into_iter()
        .enumerate()
        .filter_map(|(ix, d)| {
            let found = d.find(q)?;
            // Picking a command often lifts it a little; the match leads.
            let score = found.0.score + ctx.memory.frecency(&d.key(), ctx.now) / 3;
            Some((score, ix, d, found))
        })
        .collect();
    found.sort_by_key(|(score, ix, _, _)| (std::cmp::Reverse(*score), *ix));
    found.into_iter().take(limit).map(|(_, _, d, f)| d.row(if q.is_empty() { None } else { Some(&f) })).collect()
}

/// Places in Settings that match `q`, as Settings' own search finds them.
fn setting_rows(q: &str, cx: &App) -> Vec<Row> {
    settings::find(q, cx)
        .into_iter()
        .take(4)
        .map(|entry| {
            let title = rank::find(q, &entry.title);
            let place = entry.place();
            // Found by another word: say which.
            let keywords = entry.keywords.iter().map(|k| k.as_ref()).collect::<Vec<_>>().join(" ");
            let meta = match (&title, rank::find_word(q, &keywords)) {
                (None, Some((m, word))) => {
                    let reason = Text::matched(word.to_owned(), Some(&m));
                    Text { text: format!("{} · {place}", reason.text).into(), ranges: reason.ranges }
                }
                _ => Text::plain(place),
            };
            let label = Text::matched(entry.title.clone(), title.as_ref());
            let item = CommandItem::new().label(entry.title.clone()).child(move |_, cx| {
                let lead = Icon::new(IconName::Settings).size_4().text_color(cx.theme().muted_foreground).into_any_element();
                rows::row(lead, &label, Some(&meta), None, cx)
            });
            let key = Some(format!("s:{}", entry.target));
            Row { item, target: Target::Setting(entry), key }
        })
        .collect()
}

/// A thread: its glyph, title (with what matched), project or why it was
/// found, and age.
fn thread_row(ctx: &Ctx, thread: &Thread, title: Option<&Match>, reason: Option<Text>) -> Row {
    let project = thread.project.and_then(|p| ctx.state.projects.iter().find(|x| x.id == p)).map(|p| p.name.clone());
    let label = Text::matched(display_title(thread).to_owned(), title);
    let glyph = Glyph::live(thread, ctx.state);
    let id = thread.id;
    let meta = match (reason, thread.archived, project) {
        (Some(reason), true, _) => Text { text: format!("{} · archived", reason.text).into(), ranges: reason.ranges },
        (Some(reason), false, _) => reason,
        (None, true, Some(p)) => Text::plain(format!("{p} · archived")),
        (None, true, None) => Text::plain("Archived"),
        (None, false, Some(p)) => Text::plain(p),
        (None, false, None) => Text::default(),
    };
    let age: SharedString = crate::format::relative_time(thread.updated_ms, ctx.now).into();
    let item = CommandItem::new().label(label.text.clone()).child(move |_, cx| {
        let theme = cx.theme();
        let lead = if glyph == Glyph::Idle {
            Icon::new(Lucide::MessageSquare).size_4().text_color(theme.muted_foreground).into_any_element()
        } else {
            StatusGlyph::glyph(("palette-glyph", id.0), glyph).into_any_element()
        };
        rows::row(lead, &label, Some(&meta), Some(rows::note(age.clone(), cx)), cx)
    });
    Row { item, target: Target::Thread(id), key: Some(thread_key(id)) }
}

/// `#`: the engine's hits, one group per thread, the match highlighted in
/// each excerpt.
fn message_groups(session: &Session, ctx: &Ctx, q: &str) -> Groups {
    let slot = session.messages.borrow();
    let Some(Ok(hits)) = slot.answer_for(q) else { return Vec::new() };
    let mut groups: Groups = Vec::new();
    let mut last = None;
    for hit in hits {
        let Some(thread) = ctx.state.threads.get(&hit.thread) else { continue };
        let excerpt = hit.excerpt.replace('\n', " ");
        let (ranges, find) = rank::message_ranges(q, &excerpt);
        let label = Text { ranges, text: excerpt.into() };
        let item = CommandItem::new().label(label.text.clone()).child(move |_, cx| {
            let lead = Icon::new(Lucide::MessageSquare).size_4().text_color(cx.theme().muted_foreground).into_any_element();
            rows::row(lead, &label, None, None, cx)
        });
        let row = Row { item, target: Target::Message { thread: hit.thread, item: hit.item, query: find }, key: None };
        if last == Some(hit.thread) && let Some((_, rows)) = groups.last_mut() {
            rows.push(row);
        } else {
            let project = thread.project.and_then(|p| ctx.state.projects.iter().find(|x| x.id == p));
            let heading = match project {
                Some(p) => format!("{} · {}", display_title(thread), p.name),
                None => display_title(thread).to_owned(),
            };
            groups.push((heading.into(), vec![row]));
            last = Some(hit.thread);
        }
    }
    groups
}

/// `@`: files of the search root by name.
fn file_groups(session: &Session, q: &str, cx: &App) -> Groups {
    let (path, line) = split_line(q);
    let Some(root) = search_root(session, cx) else { return Vec::new() };
    let slot = session.files.borrow();
    let Some(Ok(files)) = slot.answer_for(path) else { return Vec::new() };
    let rows = files
        .iter()
        .filter(|f| !f.is_dir)
        .take(60)
        .map(|file| {
            let (dir, name) = match file.path.rsplit_once('/') {
                Some((dir, name)) => (dir.to_owned(), name.to_owned()),
                None => (String::new(), file.path.clone()),
            };
            let found = rank::find(path.rsplit('/').next().unwrap_or(path), &name);
            let label = Text::matched(name, found.as_ref());
            let meta = Text::plain(dir);
            let icon_path = file.path.clone();
            let item = CommandItem::new().label(file.path.clone()).child(move |_, cx| {
                let lead = crate::files::file_icon(&icon_path, false, false).size_4().text_color(cx.theme().muted_foreground);
                rows::row(lead.into_any_element(), &label, Some(&meta), None, cx)
            });
            let target = Target::File { path: file.path.clone(), line, folder: root.folder.clone() };
            Row { item, target, key: None }
        })
        .collect();
    vec![("Files".into(), rows)]
}

/// A typed path: the folder itself, to add as a project, then the folders
/// it can go on to (picking one browses into it).
fn path_groups(session: &Session, q: &str) -> Groups {
    let slot = session.paths.borrow();
    let Some(Ok(found)) = slot.answer_for(q) else { return Vec::new() };
    let mut groups: Groups = Vec::new();
    if let Some(exact) = &found.exact {
        let folder = exact.clone();
        let label = Text::plain(format!("Add {} as a project", crate::format::tilde(exact)));
        let item = CommandItem::new().label(format!("Add {exact}")).child(move |_, cx| {
            let lead = Icon::new(Lucide::FolderPlus).size_4().text_color(cx.theme().muted_foreground);
            rows::row(lead.into_any_element(), &label, None, None, cx)
        });
        let target = Target::Run(Rc::new(move |ws, window, cx| ws.add_project_path(folder.clone(), window, cx)));
        groups.push(("Add".into(), vec![Row { item, target, key: None }]));
    }
    let typed_name = q.rsplit(['/', '\\']).next().unwrap_or_default();
    let separator = if cfg!(windows) && q.contains('\\') { '\\' } else { '/' };
    let base = &q[..q.len() - typed_name.len()];
    let rows: Vec<Row> = found
        .folders
        .iter()
        .take(60)
        .map(|folder| {
            let found = rank::find(typed_name, &folder.name);
            let label = Text::matched(folder.name.clone(), found.as_ref());
            let meta = folder.repo.then(|| Text::plain("Git repository"));
            let repo = folder.repo;
            let item = CommandItem::new().label(folder.path.clone()).child(move |_, cx| {
                let icon = if repo { Lucide::FolderGit2 } else { Lucide::Folder };
                let lead = Icon::new(icon).size_4().text_color(cx.theme().muted_foreground);
                rows::row(lead.into_any_element(), &label, meta.as_ref(), None, cx)
            });
            Row { item, target: Target::Mode(format!("{base}{}{separator}", folder.name)), key: None }
        })
        .collect();
    groups.push(("Folders".into(), rows));
    groups
}

/// `%`: lines of the search root's files, one group per file.
fn content_groups(session: &Session, q: &str, cx: &App) -> Groups {
    let Some(root) = search_root(session, cx) else { return Vec::new() };
    let slot = session.contents.borrow();
    let Some(Ok(found)) = slot.answer_for(q) else { return Vec::new() };
    let mut groups: Groups = Vec::new();
    for m in &found.matches {
        // Indentation says nothing here; the ranges follow the trim.
        let text = m.text.trim_start();
        let cut = m.text.len() - text.len();
        let ranges = m
            .ranges
            .iter()
            .filter(|(start, _)| *start as usize >= cut)
            .map(|(start, end)| *start as usize - cut..*end as usize - cut)
            .collect();
        let label = Text::with_ranges(text.to_owned(), ranges);
        let number: SharedString = m.line.to_string().into();
        let icon_path = m.path.clone();
        let item = CommandItem::new().label(format!("{}:{}", m.path, m.line)).child(move |_, cx| {
            let lead = crate::files::file_icon(&icon_path, false, false).size_4().text_color(cx.theme().muted_foreground);
            rows::code_row(lead.into_any_element(), &label, Some(rows::note(number.clone(), cx)), cx)
        });
        let row = Row { item, target: Target::File { path: m.path.clone(), line: Some(m.line), folder: root.folder.clone() }, key: None };
        match groups.last_mut() {
            Some((path, rows)) if path.as_ref() == m.path => rows.push(row),
            _ => groups.push((m.path.clone().into(), vec![row])),
        }
    }
    groups
}

// ── Chrome ───────────────────────────────────────────────────────────────

fn placeholder(session: &Session, page: Option<Page>, query: &str, cx: &App) -> SharedString {
    match page {
        Some(Page::Themes) => return "Search themes…".into(),
        Some(Page::NewThreadIn) => return "Start a thread in which project?".into(),
        Some(Page::Projects) => return "Search projects…".into(),
        Some(Page::Project(_)) => return "Search this project’s actions…".into(),
        None => {}
    }
    let root = || search_root(session, cx).map_or_else(|| "the project".to_owned(), |r| r.name);
    match Mode::of(query).0 {
        Mode::All => "Search threads, commands and settings".into(),
        Mode::Commands => "Run a command…".into(),
        Mode::Messages => "Search the text of every message…".into(),
        Mode::Files => format!("Find a file in {} (name:line opens at the line)", root()).into(),
        Mode::Contents => format!("Search the text of {}’s files…", root()).into(),
        Mode::Paths => "A folder to add: ~/Code/app, ./packages/web (from the project)…".into(),
    }
}

fn empty_text(session: &Session, query: &str, cx: &App) -> SharedString {
    if !session.pages.borrow().is_empty() {
        return "Nothing matches.".into();
    }
    let (mode, rest) = Mode::of(query);
    let short = rest.chars().count() < MIN_TEXT_QUERY;
    match mode {
        Mode::All => "Nothing matches. Start with # to search messages, or % to search files.".into(),
        Mode::Commands => "No command matches.".into(),
        Mode::Messages if short => "Type at least two characters to search messages.".into(),
        Mode::Messages => match session.messages.borrow().answer_for(rest) {
            Some(Err(error)) => format!("Couldn’t search messages. {error}").into(),
            Some(Ok(_)) => "No message contains that.".into(),
            None => "Searching…".into(),
        },
        _ if search_root(session, cx).is_none() => "Add a project to search its files.".into(),
        Mode::Files if split_line(rest).0.is_empty() => "Type part of a file’s name.".into(),
        Mode::Files => match session.files.borrow().answer_for(split_line(rest).0) {
            Some(Err(error)) => format!("Couldn’t list files. {error}").into(),
            Some(Ok(_)) => "No file has that name.".into(),
            None => "Searching…".into(),
        },
        Mode::Paths => match session.paths.borrow().answer_for(rest) {
            Some(Err(error)) => error.clone().into(),
            Some(Ok(found)) if found.folder.is_empty() => "There is no such folder.".into(),
            Some(Ok(_)) => "No folder there starts with that.".into(),
            None => "Looking…".into(),
        },
        Mode::Contents if short => "Type at least two characters to search the files’ text.".into(),
        Mode::Contents => match session.contents.borrow().answer_for(rest) {
            Some(Err(error)) => format!("Couldn’t search the files. {error}").into(),
            Some(Ok(_)) => "No file contains that.".into(),
            None => "Searching…".into(),
        },
    }
}

/// The keys that work here, and what a search found.
fn render_footer(session: &Session, state: &CommandState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let query = state.query(cx);
    let in_menu = !session.pages.borrow().is_empty();
    let hint = |keys: &[&'static str], label: &'static str| {
        h_flex().gap_1().children(keys.iter().map(|k| ui::keycap(k))).child(label)
    };
    let escape = if !query.is_empty() {
        "Clear"
    } else if in_menu {
        "Back"
    } else {
        "Close"
    };
    // Enter's word follows the highlighted row: a command runs, a theme
    // is used, everything else opens.
    let enter = state
        .selected_index()
        .and_then(|ix| session.targets.borrow().get(ix.section).and_then(|s| s.get(ix.row)).map(|(t, _)| enter_label(t)));
    let (mode, rest) = Mode::of(&query);
    let status: Option<String> = match mode {
        _ if in_menu => None,
        Mode::Contents => session.contents.borrow().answer_for(rest).and_then(|r| r.as_ref().ok()).map(|found| {
            let files = found.matches.iter().map(|m| m.path.as_str()).collect::<std::collections::HashSet<_>>().len();
            let lines = found.matches.len();
            let more = if found.truncated { "First " } else { "" };
            format!("{more}{lines} line{} in {files} file{}", plural(lines), plural(files))
        }),
        Mode::Messages => session.messages.borrow().answer_for(rest).and_then(|r| r.as_ref().ok()).map(|hits| {
            format!("{} message{}", hits.len(), plural(hits.len()))
        }),
        Mode::Paths => session.paths.borrow().answer_for(rest).and_then(|r| r.as_ref().ok()).filter(|f| !f.folder.is_empty()).map(|f| {
            format!("In {}", crate::format::tilde(&f.folder))
        }),
        Mode::Files | Mode::All | Mode::Commands => None,
    };
    let status = status.or_else(|| match mode {
        Mode::Files | Mode::Contents if !in_menu => search_root(session, cx).map(|r| format!("In {}", r.name)),
        _ => None,
    });
    h_flex()
        .w_full()
        .px_3()
        .py_1p5()
        .gap_4()
        .border_t_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(hint(&["up", "down"], "Move"))
        .when_some(enter, |el, enter| el.child(hint(&["enter"], enter)))
        .map(|el| match (in_menu, query.is_empty()) {
            (true, true) => el.child(hint(&["backspace", "escape"], "Back")),
            (true, false) => el.child(hint(&["escape"], escape)),
            (false, _) => el.child(hint(&["escape"], escape)),
        })
        .child(div().flex_1())
        .children(status.map(|s| div().truncate().child(s)))
        .into_any_element()
}

/// What Enter does to a row, in one word.
fn enter_label(target: &Target) -> &'static str {
    match target {
        Target::Action(_) | Target::Run(_) | Target::NewThreadIn(_) => "Run",
        Target::Theme { .. } => "Use",
        Target::Thread(_)
        | Target::Message { .. }
        | Target::File { .. }
        | Target::Setting(_)
        | Target::Page(_)
        | Target::Mode(_)
        | Target::ModeIn(..) => "Open",
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[cfg(test)]
mod tests {
    use super::{Groups, Mode, Row, Target, needs_you, next_mode, promote, split_line};
    use orbit_proto::{Thread, ThreadStatus};
    use gpui_kit::component::command::CommandItem;
    use orbit_proto::ColorMode;

    #[test]
    fn cycle_appearance_goes_system_light_dark_and_round() {
        assert_eq!(next_mode(ColorMode::System), ColorMode::Light);
        assert_eq!(next_mode(ColorMode::Light), ColorMode::Dark);
        assert_eq!(next_mode(ColorMode::Dark), ColorMode::System);
    }

    #[test]
    fn the_first_character_picks_the_mode() {
        assert_eq!(Mode::of("pars"), (Mode::All, "pars"));
        assert_eq!(Mode::of("> run "), (Mode::Commands, "run"));
        assert_eq!(Mode::of("#token"), (Mode::Messages, "token"));
        assert_eq!(Mode::of("@main.rs:12"), (Mode::Files, "main.rs:12"));
        assert_eq!(Mode::of("%fn search"), (Mode::Contents, "fn search"));
        assert_eq!(Mode::of("~/Code/or"), (Mode::Paths, "~/Code/or"));
        assert_eq!(Mode::of("/srv"), (Mode::Paths, "/srv"));
        assert_eq!(Mode::of("./packages"), (Mode::Paths, "./packages"));
        assert_eq!(Mode::of("../other"), (Mode::Paths, "../other"));
        assert_eq!(Mode::of(".env").0, Mode::All, "a dotted word is a search");
        assert_eq!(Mode::of(""), (Mode::All, ""));
    }

    #[test]
    fn a_trailing_number_is_a_line() {
        assert_eq!(split_line("src/main.rs:42"), ("src/main.rs", Some(42)));
        assert_eq!(split_line("src/main.rs"), ("src/main.rs", None));
        assert_eq!(split_line("a:b"), ("a:b", None));
        assert_eq!(split_line(":3"), (":3", None));
    }

    #[test]
    fn needs_you_agrees_with_the_sidebar() {
        let failed = |unread| Thread { status: ThreadStatus::Failed { message: "x".into() }, unread, ..Default::default() };
        assert!(needs_you(&failed(true)), "an unseen failure needs you");
        assert!(!needs_you(&failed(false)), "a seen failure is ready again");
        assert!(needs_you(&Thread { status: ThreadStatus::RateLimited { resets_ms: 0 }, ..Default::default() }));
        assert!(needs_you(&Thread { status: ThreadStatus::Waiting, ..Default::default() }));
        assert!(!needs_you(&Thread { unread: true, ..Default::default() }), "a new result is not a request");
    }

    fn row(key: &str) -> Row {
        Row { item: CommandItem::new().label(key.to_owned()), target: Target::Mode(String::new()), key: Some(key.to_owned()) }
    }

    #[test]
    fn the_last_pick_for_a_query_comes_first() {
        let mut groups: Groups = vec![("Threads".into(), vec![row("t:1"), row("t:2")]), ("Commands".into(), vec![row("c:a"), row("c:b")])];
        promote(&mut groups, "c:b");
        let order: Vec<(String, Vec<String>)> = groups
            .iter()
            .map(|(label, rows)| (label.to_string(), rows.iter().map(|r| r.key.clone().unwrap()).collect()))
            .collect();
        assert_eq!(
            order,
            vec![("Commands".into(), vec!["c:b".into(), "c:a".into()]), ("Threads".into(), vec!["t:1".into(), "t:2".into()])]
        );
        // A key no row has changes nothing.
        promote(&mut groups, "t:9");
        assert_eq!(groups[0].0.as_ref(), "Commands");
    }
}
