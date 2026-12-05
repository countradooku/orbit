//! The file viewer: one file of the thread's workspace, to read or edit.
//!
//! * Text in the editor component the review's diffs use (the same
//!   tree-sitter grammars), with line numbers, search (`mod-f`), go to line
//!   (`ctrl-g`), word wrap and Copy contents. Edits save themselves a moment
//!   after typing stops, and on Save (`mod-s`); a save never writes over a
//!   change made on disk since the file was read (the agent's): it asks
//!   first. When a save fails the edits stay in the editor, unsaved.
//! * Markdown, HTML, CSV and TSV, notebooks, Mermaid and SVG have a
//!   rendered view beside their source; HTML also opens in the preview
//!   browser.
//! * Files too large for the editor are read whole into a virtualized,
//!   read-only list of lines (see [`preview::large`]).
//! * Everything else (PDF, Office, EPUB, archives, fonts, audio, pictures,
//!   binary) is shown by [`FilePreview`]; Save as… copies any file out.
//! * Select lines and comment: the comment goes to the composer as a
//!   review-comment chip with the quoted lines.
//! * Only files inside the workspace open here; paths outside it open in
//!   the user's editor, so nothing outside the workspace is ever written.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState, RopeExt as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::editor;
use super::preview::large::{LargeText, MAX_LARGE, count_lines, render_large};
use super::preview::{FilePreview, FilePreviewEvent, Format, format_of};
use crate::app_state::{AppEvent, AppState};
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

gpui_kit::actions!(
    viewer,
    [
        /// Goes to a line of the open file.
        GoToLine,
        /// Closes the file viewer.
        CloseViewer,
        /// Saves the open file now.
        SaveFile,
        /// Comments on the selected lines of the open file.
        CommentOnSelection,
    ]
);

const CONTEXT: &str = "FileViewer";
/// Bytes read for a text file into the editor.
const READ_LIMIT: u32 = 4 * 1024 * 1024;
/// Lines the editor holds at most; longer files open in the large view.
pub const MAX_LINES: usize = 50_000;
/// The status line's note on a file that is not UTF-8 text.
pub const NOT_UTF8: &str = "read-only: not UTF-8 text, so bytes Orbit can’t read show as \u{FFFD}";
/// How long typing pauses before the file saves itself.
const AUTOSAVE: Duration = Duration::from_millis(900);

/// A whole file read: its bytes, its size and when it was changed.
type WholeFile = Result<(Vec<u8>, u64, u64), String>;

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-g", GoToLine, Some(CONTEXT)),
        KeyBinding::new("escape", CloseViewer, Some("FileViewer && !Input")),
        KeyBinding::new(crate::actions::platform("cmd-s", "ctrl-s"), SaveFile, Some(CONTEXT)),
        KeyBinding::new(crate::actions::platform("cmd-alt-m", "ctrl-alt-m"), CommentOnSelection, Some(CONTEXT)),
    ]);
}

pub enum FileViewerEvent {
    Close,
    Mention(String),
    /// Open this file (absolute path) in the preview browser.
    OpenInBrowser(String),
    /// A comment on lines of the file, for the composer.
    Comment { path: String, line: Option<u32>, quote: String, comment: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Rendered,
    Source,
}

enum Content {
    Loading,
    /// In the editor.
    Text { lines: usize },
    /// Too large for the editor: the whole file, read-only.
    Large(Arc<LargeText>),
    /// Shown by a preview.
    Preview(Entity<FilePreview>),
    Error(String),
}

/// Where saving stands.
#[derive(Clone, PartialEq, Eq)]
enum Saving {
    Saved,
    /// Edits not written yet.
    Dirty,
    InFlight,
    /// The file changed on disk since it was read; the edits wait.
    Conflict,
    /// The last save failed; the edits wait.
    Failed(String),
}

/// A comment being written on lines of the file.
struct Draft {
    input: Entity<InputState>,
    /// 1-based, inclusive.
    lines: (u32, u32),
    quote: String,
}

pub struct FileViewer {
    app: Entity<AppState>,
    thread: ThreadId,
    path: String,
    absolute: Option<String>,
    size: u64,
    modified_ms: u64,
    format: Format,
    mode: Mode,
    content: Content,
    editor: Entity<EditorState>,
    wrap: bool,
    /// The rendered view of a text file, made from the editor's text.
    rendered: Option<Entity<FilePreview>>,
    /// The editor's text changed since `rendered` was made.
    rendered_stale: bool,
    saving: Saving,
    /// Set while the viewer itself puts text in the editor.
    loading_text: bool,
    autosave: Task<()>,
    goto: Option<Entity<InputState>>,
    draft: Option<Draft>,
    large_scroll: UniformListScrollHandle,
    large_line: Option<usize>,
    /// The line to show once the text is in.
    pending_line: Option<u32>,
    /// The file changed on disk since it was read.
    stale: bool,
    /// The text read held invalid UTF-8: shown read-only, since saving the
    /// replacement characters back would change the file's other bytes.
    not_utf8: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FileViewerEvent> for FileViewer {}

impl FileViewer {
    pub fn new(
        app: Entity<AppState>,
        thread: ThreadId,
        path: String,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let format = format_of(&path, &[]);
        let editor = cx.new(|cx| EditorState::new(window, cx).language(format.language()).line_number(true).soft_wrap(false));
        let watched = path.clone();
        let mut subscriptions = vec![cx.subscribe(&app, move |this, _, event: &AppEvent, cx| {
            if let AppEvent::Workspace(t) = event
                && *t == this.thread
                && !this.stale
                && !matches!(this.content, Content::Loading | Content::Error(_))
                && this
                    .app
                    .read(cx)
                    .state()
                    .workspace
                    .get(&this.thread)
                    .is_some_and(|files| files.iter().any(|f| f.path.replace('\\', "/") == watched))
            {
                this.check_disk(cx);
            }
        })];
        subscriptions.push(cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && !this.loading_text {
                this.edited(cx);
            }
        }));
        let mut viewer = Self {
            app,
            thread,
            path,
            absolute: None,
            size: 0,
            modified_ms: 0,
            format,
            mode: if format.rendered_label().is_some() { Mode::Rendered } else { Mode::Source },
            content: Content::Loading,
            editor,
            wrap: false,
            rendered: None,
            rendered_stale: true,
            saving: Saving::Saved,
            loading_text: false,
            autosave: Task::ready(()),
            goto: None,
            draft: None,
            large_scroll: UniformListScrollHandle::new(),
            large_line: None,
            pending_line: line,
            stale: false,
            not_utf8: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        viewer.load(window, cx);
        viewer
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    fn root(&self) -> WorkspaceRoot {
        WorkspaceRoot::Thread(self.thread)
    }

    // ── Reading ──────────────────────────────────────────────────────────

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stale = false;
        self.saving = Saving::Saved;
        if !self.format.is_text() {
            self.load_bytes(window, cx);
            return;
        }
        let command = Command::Workspace(WorkspaceCommand::ReadFile { root: self.root(), path: self.path.clone(), max_bytes: READ_LIMIT });
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| this.loaded(result, window, cx));
        })
        .detach();
    }

    fn loaded(&mut self, result: Result<Reply, String>, window: &mut Window, cx: &mut Context<Self>) {
        let file = match result {
            Ok(Reply::Workspace(WorkspaceReply::File(file))) => file,
            Ok(_) => return,
            Err(message) => {
                self.content = Content::Error(message);
                cx.notify();
                return;
            }
        };
        self.absolute = Some(file.absolute.clone());
        self.size = file.size;
        self.modified_ms = file.modified_ms;
        match file.body {
            FileBody::Text { text, truncated, not_utf8 } => {
                let lines = count_lines(&text);
                if truncated || lines > MAX_LINES {
                    self.load_large(window, cx);
                    return;
                }
                self.not_utf8 = not_utf8;
                self.loading_text = true;
                let shown = SharedString::from(text);
                self.editor.update(cx, |state, cx| {
                    state.set_readonly(not_utf8, cx);
                    state.set_value(shown, window, cx);
                });
                self.loading_text = false;
                self.rendered_stale = true;
                self.content = Content::Text { lines };
                if self.mode == Mode::Rendered {
                    self.make_rendered(window, cx);
                }
            }
            // The name looked like text, the bytes are not.
            FileBody::Image { .. } | FileBody::Binary => {
                self.format = Format::Binary;
                self.load_bytes(window, cx);
                return;
            }
        }
        if let Some(line) = self.pending_line.take() {
            self.go_to_line(Some(line), window, cx);
        }
        cx.notify();
    }

    /// Reads the whole file (in parts of at most [`MAX_READ_BYTES`]).
    fn read_all(&self, limit: u64, cx: &mut Context<Self>) -> Task<WholeFile> {
        let (app, root, path) = (self.app.clone(), self.root(), self.path.clone());
        cx.spawn(async move |_, cx| {
            let mut data = Vec::new();
            let (mut size, mut modified);
            loop {
                let command = Command::Workspace(WorkspaceCommand::ReadBytes {
                    root,
                    path: path.clone(),
                    offset: data.len() as u64,
                    max_bytes: MAX_READ_BYTES,
                });
                let task = cx.update(|cx| app.update(cx, |app, cx| app.call(command, cx)));
                match task.await? {
                    Reply::Workspace(WorkspaceReply::Bytes { data: part, size: total, modified_ms }) => {
                        (size, modified) = (total, modified_ms);
                        if total > limit {
                            return Err(format!("It is {}; Orbit shows files up to {} here.", format_size(total), format_size(limit)));
                        }
                        let done = part.is_empty();
                        data.extend_from_slice(&part);
                        if done || data.len() as u64 >= total {
                            break;
                        }
                    }
                    _ => return Err("The host sent something unexpected.".into()),
                }
            }
            Ok((data, size, modified))
        })
    }

    fn load_bytes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.read_all(u64::from(MAX_READ_BYTES), cx);
        let name = self.path.rsplit('/').next().unwrap_or(&self.path).to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok((data, size, modified)) => {
                        this.size = size;
                        this.modified_ms = modified;
                        let preview = cx.new(|cx| FilePreview::new(name, data.into(), window, cx));
                        this.content = Content::Preview(preview);
                    }
                    Err(message) => this.content = Content::Error(message),
                }
                this.fill_absolute(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn load_large(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.content = Content::Loading;
        let task = self.read_all(MAX_LARGE, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let indexed = match result {
                Ok((data, size, modified)) => {
                    let text = cx.background_spawn(async move { LargeText::new(&data) }).await;
                    Ok((Arc::new(text), size, modified))
                }
                Err(message) => Err(message),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                match indexed {
                    Ok((text, size, modified)) => {
                        this.size = size;
                        this.modified_ms = modified;
                        this.mode = Mode::Source;
                        this.content = Content::Large(text);
                        if let Some(line) = this.pending_line.take() {
                            this.go_to_line(Some(line), window, cx);
                        }
                    }
                    Err(message) => this.content = Content::Error(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The absolute path, for files read as bytes (the reply doesn't say).
    fn fill_absolute(&mut self, cx: &App) {
        if self.absolute.is_some() {
            return;
        }
        let state = self.app.read(cx).state();
        let Some(thread) = state.threads.get(&self.thread) else { return };
        let root = thread
            .workspace
            .worktree
            .clone()
            .or_else(|| thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.path.clone()));
        self.absolute = root.map(|r| std::path::Path::new(&r).join(self.path.replace('/', std::path::MAIN_SEPARATOR_STR)).display().to_string());
    }

    /// The file changed in the workspace: stale unless it is our own save.
    fn check_disk(&mut self, cx: &mut Context<Self>) {
        let command = Command::Workspace(WorkspaceCommand::ReadBytes { root: self.root(), path: self.path.clone(), offset: 0, max_bytes: 0 });
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Workspace(WorkspaceReply::Bytes { modified_ms, .. })) = result
                    && modified_ms != this.modified_ms
                    && this.saving != Saving::InFlight
                {
                    this.stale = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ── Editing and saving ───────────────────────────────────────────────

    fn editable(&self) -> bool {
        matches!(self.content, Content::Text { .. }) && !self.not_utf8
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        self.rendered_stale = true;
        if matches!(self.saving, Saving::Conflict | Saving::Failed(_)) {
            // Waits for the user's choice or the next Save.
            cx.notify();
            return;
        }
        self.saving = Saving::Dirty;
        self.autosave = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTOSAVE).await;
            let _ = this.update(cx, |this, cx| this.save(false, cx));
        });
        cx.notify();
    }

    /// Writes the editor's text. `force` writes over a change on disk.
    fn save(&mut self, force: bool, cx: &mut Context<Self>) {
        if !self.editable() || matches!(self.saving, Saving::Saved | Saving::InFlight) && !force {
            return;
        }
        if self.saving == Saving::Conflict && !force {
            return;
        }
        let text = self.editor.read(cx).value().to_string();
        let command = Command::Workspace(WorkspaceCommand::SaveFile {
            root: self.root(),
            path: self.path.clone(),
            text: text.clone(),
            expected_modified_ms: if force { None } else { Some(self.modified_ms) },
        });
        self.saving = Saving::InFlight;
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Reply::Workspace(WorkspaceReply::FileSaved { size, modified_ms })) => {
                        this.size = size;
                        this.modified_ms = modified_ms;
                        this.stale = false;
                        // Typing went on while it saved: those edits save next.
                        if this.editor.read(cx).value().as_ref() == text {
                            this.saving = Saving::Saved;
                        } else {
                            this.saving = Saving::Dirty;
                            this.edited(cx);
                        }
                    }
                    Ok(_) => this.saving = Saving::Failed("The host sent something unexpected.".into()),
                    Err(message) if message.starts_with(CHANGED_ON_DISK) => this.saving = Saving::Conflict,
                    Err(message) => this.saving = Saving::Failed(message),
                }
                if let Content::Text { lines } = &mut this.content {
                    *lines = this.editor.read(cx).text().lines_len().max(1);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_now(&mut self, _: &SaveFile, _: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.saving, Saving::Failed(_)) {
            self.saving = Saving::Dirty;
        }
        self.save(false, cx);
    }

    /// Writes pending edits before the viewer goes away.
    pub fn flush(&mut self, cx: &mut Context<Self>) {
        if self.saving == Saving::Dirty {
            self.autosave = Task::ready(());
            self.save(false, cx);
        }
    }

    /// Unsaved edits (or a save that couldn't go through).
    pub fn has_unsaved(&self) -> bool {
        matches!(self.saving, Saving::Dirty | Saving::InFlight | Saving::Conflict | Saving::Failed(_))
    }

    fn discard_and_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saving = Saving::Saved;
        self.autosave = Task::ready(());
        self.load(window, cx);
    }

    // ── Views ────────────────────────────────────────────────────────────

    fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = mode;
        if mode == Mode::Rendered {
            self.make_rendered(window, cx);
        }
        cx.notify();
    }

    /// The rendered view, from the editor's text as it is now.
    fn make_rendered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rendered_stale && self.rendered.is_some() {
            return;
        }
        let text = self.editor.read(cx).value().to_string();
        let name = self.path.rsplit('/').next().unwrap_or(&self.path).to_owned();
        let preview = cx.new(|cx| {
            let mut preview = FilePreview::loading(name, cx).rendered_only().with_browser();
            preview.set_bytes(text.into_bytes().into(), window, cx);
            preview
        });
        self._subscriptions.push(cx.subscribe(&preview, |this, _, event: &FilePreviewEvent, cx| match event {
            FilePreviewEvent::OpenInBrowser => {
                if let Some(path) = this.absolute.clone() {
                    this.flush(cx);
                    cx.emit(FileViewerEvent::OpenInBrowser(path));
                }
            }
        }));
        self.rendered = Some(preview);
        self.rendered_stale = false;
    }

    fn set_wrap(&mut self, wrap: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.wrap = wrap;
        self.editor.update(cx, |s, cx| s.set_soft_wrap(wrap, window, cx));
        if let Content::Preview(preview) = &self.content {
            preview.update(cx, |p, cx| p.set_wrap(wrap, window, cx));
        }
        cx.notify();
    }

    fn copy_text(&self, cx: &App) -> Option<String> {
        match &self.content {
            Content::Text { .. } => Some(self.editor.read(cx).value().to_string()),
            Content::Large(text) => Some(text.text().to_owned()),
            Content::Preview(preview) => preview.read(cx).copy_text(),
            _ => None,
        }
    }

    /// Shows `line` (1-based) with the cursor on it.
    pub fn go_to_line(&mut self, line: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = line.filter(|l| *l > 0) else { return };
        match &self.content {
            Content::Text { .. } => {
                self.mode = Mode::Source;
                let row = line.saturating_sub(1);
                self.editor.update(cx, |state, cx| state.set_cursor_position(gpui_kit::component::input::Position::new(row, 0), window, cx));
            }
            Content::Large(text) => {
                let ix = (line as usize - 1).min(text.lines().saturating_sub(1));
                self.large_line = Some(ix);
                self.large_scroll.scroll_to_item(ix, ScrollStrategy::Center);
            }
            _ => self.pending_line = Some(line),
        }
        cx.notify();
    }

    fn line_count(&self, cx: &App) -> Option<usize> {
        match &self.content {
            Content::Text { .. } => Some(self.editor.read(cx).text().lines_len().max(1)),
            Content::Large(text) => Some(text.lines()),
            _ => None,
        }
    }

    fn open_goto(&mut self, _: &GoToLine, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lines) = self.line_count(cx) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(format!("Line, 1 to {lines}")));
        self._subscriptions.push(cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                let line = input.read(cx).value().trim().parse::<u32>().ok();
                this.goto = None;
                this.go_to_line(line, window, cx);
            }
            InputEvent::Blur => {
                this.goto = None;
                cx.notify();
            }
            _ => {}
        }));
        let focus = input.clone();
        window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
        self.goto = Some(input);
        cx.notify();
    }

    // ── Comments ─────────────────────────────────────────────────────────

    /// The selected lines (1-based, inclusive) and their text, else the
    /// cursor's line.
    fn selected_lines(&self, cx: &App) -> Option<((u32, u32), String)> {
        if !matches!(self.content, Content::Text { .. }) {
            return None;
        }
        let state = self.editor.read(cx);
        let range = state.selected_range();
        let text = state.value();
        Some(lines_of(&text, range))
    }

    fn comment(&mut self, _: &CommentOnSelection, window: &mut Window, cx: &mut Context<Self>) {
        let Some((lines, quote)) = self.selected_lines(cx) else { return };
        self.mode = Mode::Source;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Comment for the agent, then Enter"));
        self._subscriptions.push(cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let comment = input.read(cx).value().trim().to_owned();
                this.send_comment(comment, window, cx);
            }
        }));
        let focus = input.clone();
        window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
        self.draft = Some(Draft { input, lines, quote });
        cx.notify();
    }

    fn send_comment(&mut self, comment: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.take() else { return };
        if comment.is_empty() {
            cx.notify();
            return;
        }
        cx.emit(FileViewerEvent::Comment { path: self.path.clone(), line: Some(draft.lines.0), quote: draft.quote, comment });
        let focus = self.editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close(&mut self, _: &CloseViewer, _: &mut Window, cx: &mut Context<Self>) {
        if self.draft.take().is_some() {
            cx.notify();
            return;
        }
        self.flush(cx);
        cx.emit(FileViewerEvent::Close);
    }

    /// Copies the file to a place the user picks (Save as…).
    fn save_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path).to_owned();
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(std::path::PathBuf::from);
        let dir = home.map(|h| h.join("Downloads")).filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir);
        let picked = cx.prompt_for_new_path(&dir, Some(&name));
        let read = self.read_all(u64::MAX, cx);
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(target))) = picked.await else { return };
            let result = match read.await {
                Ok((data, _, _)) => std::fs::write(&target, data).map_err(|e| e.to_string()),
                Err(message) => Err(message),
            };
            let _ = cx.update(|window, cx| match result {
                Ok(()) => window.push_notification(format!("Saved {}", target.display()), cx),
                Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t save a copy"), cx),
            });
        })
        .detach();
    }

    // ── Rendering ────────────────────────────────────────────────────────

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let message = |text: String, cx: &App| {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .p_8()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element()
        };
        match &self.content {
            Content::Loading => message("Reading…".into(), cx),
            Content::Error(error) => {
                let open = self.absolute.clone();
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .p_8()
                    .child(div().text_sm().text_color(theme.muted_foreground).child(error.clone()))
                    .when_some(open, |el, path| {
                        el.child(
                            Button::new("viewer-open-default")
                                .outline()
                                .small()
                                .label("Open with the default app")
                                .on_click(move |_, _, cx| cx.open_with_system(std::path::Path::new(&path))),
                        )
                    })
                    .into_any_element()
            }
            Content::Preview(preview) => preview.clone().into_any_element(),
            Content::Large(text) => render_large(text.clone(), &self.large_scroll, self.large_line, cx),
            Content::Text { .. } => match (self.mode, &self.rendered) {
                (Mode::Rendered, Some(rendered)) if self.format.rendered_label().is_some() => rendered.clone().into_any_element(),
                _ => Editor::new(&self.editor).bordered(false).h_full().into_any_element(),
            },
        }
    }

    fn render_status(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let lines = self.line_count(cx).map(|l| if l == 1 { "1 line".to_owned() } else { format!("{l} lines") });
        let size = format_size(self.size);
        let info = match &self.content {
            Content::Loading | Content::Error(_) => return None,
            Content::Large(text) if text.not_utf8() => format!("{} · {size} · {NOT_UTF8}", lines.unwrap_or_default()),
            Content::Large(_) => format!("{} · {size} · read-only: too large to edit here", lines.unwrap_or_default()),
            Content::Preview(_) => size,
            Content::Text { .. } if self.not_utf8 => format!("{} · {size} · {NOT_UTF8}", lines.unwrap_or_default()),
            Content::Text { .. } => format!("{} · {size}", lines.unwrap_or_default()),
        };
        let state: Option<(String, Hsla)> = match &self.saving {
            Saving::Saved => None,
            Saving::Dirty => Some(("Unsaved".into(), theme.muted_foreground)),
            Saving::InFlight => Some(("Saving…".into(), theme.muted_foreground)),
            Saving::Conflict => Some(("Not saved: changed on disk".into(), theme.warning)),
            Saving::Failed(e) => Some((format!("Not saved: {e}"), theme.danger)),
        };
        Some(
            h_flex()
                .h_6()
                .flex_none()
                .px_3()
                .gap_2()
                .border_t_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(info)
                .when_some(state, |el, (text, color)| el.child("·").child(div().min_w_0().truncate().text_color(color).child(text)))
                .into_any_element(),
        )
    }

    fn render_conflict(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.saving != Saving::Conflict {
            return None;
        }
        let theme = cx.theme().clone();
        Some(
            h_flex()
                .flex_none()
                .px_3()
                .py_1p5()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.warning.opacity(0.12))
                .text_xs()
                .child(div().flex_1().min_w_0().child("This file changed on disk since you opened it. Your edits are kept here, unsaved."))
                .child(
                    Button::new("conflict-reload")
                        .ghost()
                        .xsmall()
                        .label("Reload from disk")
                        .tooltip("Drop your edits and read the file again")
                        .on_click(cx.listener(|this, _, window, cx| this.discard_and_reload(window, cx))),
                )
                .child(
                    Button::new("conflict-overwrite")
                        .outline()
                        .xsmall()
                        .label("Save mine")
                        .tooltip("Write your version over the one on disk")
                        .on_click(cx.listener(|this, _, _, cx| this.save(true, cx))),
                )
                .into_any_element(),
        )
    }

    fn render_draft(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let draft = self.draft.as_ref()?;
        let theme = cx.theme().clone();
        let (start, end) = draft.lines;
        let label = if start == end { format!("Comment on line {start}") } else { format!("Comment on lines {start}–{end}") };
        let input = draft.input.clone();
        Some(
            v_flex()
                .flex_none()
                .px_3()
                .py_2()
                .gap_1p5()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.muted.opacity(0.4))
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(label))
                .child(Input::new(&draft.input).small())
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("comment-cancel").ghost().xsmall().label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                            this.draft = None;
                            cx.notify();
                        })))
                        .child(
                            Button::new("comment-add").primary().xsmall().label("Add to composer").on_click(cx.listener(move |this, _, window, cx| {
                                let comment = input.read(cx).value().trim().to_owned();
                                this.send_comment(comment, window, cx);
                            })),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// The 1-based lines a byte range of `text` covers, and their text; an
/// empty range is the line it sits on.
pub fn lines_of(text: &str, range: std::ops::Range<usize>) -> ((u32, u32), String) {
    let start = range.start.min(text.len());
    let mut end = range.end.min(text.len()).max(start);
    // A selection that ends at the start of a line doesn't take that line.
    if end > start && text[..end].ends_with('\n') {
        end -= 1;
    }
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |i| end + i);
    let first = text[..line_start].matches('\n').count() as u32 + 1;
    let last = first + text[line_start..line_end].matches('\n').count() as u32;
    ((first, last), text[line_start..line_end].to_owned())
}

impl Focusable for FileViewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FileViewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (dir, name) = match self.path.rsplit_once('/') {
            Some((dir, name)) => (Some(format!("{dir}/")), name.to_owned()),
            None => (None, self.path.clone()),
        };
        let is_text = matches!(self.content, Content::Text { .. });
        let has_modes = is_text && self.format.rendered_label().is_some();
        let source_shown = matches!(self.content, Content::Large(_)) || (is_text && (self.mode == Mode::Source || !has_modes));
        let preview_toolbar = match &self.content {
            Content::Preview(preview) => Some(preview.update(cx, |p, cx| p.render_toolbar(cx))),
            Content::Text { .. } if self.mode == Mode::Rendered && has_modes => {
                self.rendered.clone().map(|r| r.update(cx, |p, cx| p.render_toolbar(cx)))
            }
            _ => None,
        };
        let copy = self.copy_text(cx);
        let absolute = self.absolute.clone();
        let path = self.path.clone();
        let view = cx.entity().downgrade();
        let dirty = matches!(self.saving, Saving::Dirty | Saving::Failed(_));
        v_flex()
            .size_full()
            .bg(theme.background)
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::open_goto))
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::save_now))
            .on_action(cx.listener(Self::comment))
            .child(
                h_flex()
                    .h_8()
                    .flex_none()
                    .pl_3()
                    .pr_1()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(super::file_icon(&self.path, false, false).xsmall().flex_none().text_color(theme.muted_foreground))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .child(div().flex_shrink(1.).min_w_0().truncate().text_color(theme.muted_foreground).children(dir))
                            .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(name))
                            .when(self.has_unsaved(), |el| {
                                el.child(div().flex_none().ml_1().size_1p5().rounded_full().bg(theme.muted_foreground))
                            }),
                    )
                    .when(self.stale, |el| {
                        el.child(
                            Button::new("viewer-reload")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label("Changed on disk")
                                .tooltip("Read the file again")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.has_unsaved() {
                                        this.saving = Saving::Conflict;
                                        this.stale = false;
                                        cx.notify();
                                    } else {
                                        this.load(window, cx);
                                    }
                                })),
                        )
                    })
                    .when(has_modes, |el| {
                        let selected = if self.mode == Mode::Rendered { 0 } else { 1 };
                        let view = view.clone();
                        el.child(
                            TabBar::new("viewer-mode")
                                .xsmall()
                                .segmented()
                                .child(Tab::new().label(self.format.rendered_label().unwrap_or("Preview")))
                                .child(Tab::new().label("Source"))
                                .selected_index(selected)
                                .on_click(move |ix, window, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        this.set_mode(if *ix == 0 { Mode::Rendered } else { Mode::Source }, window, cx)
                                    });
                                }),
                        )
                    })
                    .children(preview_toolbar)
                    .when(source_shown, |el| {
                        let wrap = self.wrap;
                        el.child(
                            Button::new("viewer-wrap")
                                .ghost()
                                .xsmall()
                                .icon(Lucide::TextWrap)
                                .selected(wrap)
                                .disabled(matches!(self.content, Content::Large(_)))
                                .named_tooltip(if wrap { "Turn off word wrap" } else { "Turn on word wrap" })
                                .on_click(cx.listener(move |this, _, window, cx| this.set_wrap(!wrap, window, cx))),
                        )
                    })
                    .when(is_text || matches!(self.content, Content::Large(_)), |el| {
                        el.child(
                            Button::new("viewer-copy").ghost().xsmall().icon(IconName::Copy).named_tooltip("Copy contents").on_click(
                                cx.listener(|this, _, window, cx| {
                                    if let Some(text) = this.copy_text(cx) {
                                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                                        window.push_notification("Copied the contents", cx);
                                    }
                                }),
                            ),
                        )
                    })
                    .when(is_text, |el| {
                        el.child(
                            Button::new("viewer-save")
                                .ghost()
                                .xsmall()
                                .icon(Lucide::Save)
                                .disabled(!dirty)
                                .named_tooltip_with_action("Save", &SaveFile, Some(CONTEXT))
                                .on_click(cx.listener(|this, _, window, cx| this.save_now(&SaveFile, window, cx))),
                        )
                    })
                    .when(self.line_count(cx).is_some(), |el| {
                        el.child(
                            Button::new("viewer-goto")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ArrowDown)
                                .named_tooltip_with_action("Go to line…", &GoToLine, Some(CONTEXT))
                                .on_click(cx.listener(|this, _, window, cx| this.open_goto(&GoToLine, window, cx))),
                        )
                    })
                    .when_some(absolute.clone(), |el, absolute| {
                        let editor_view = cx.entity().downgrade();
                        el.child(
                            Button::new("viewer-open")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ExternalLink)
                                .named_tooltip(editor::open_label(cx))
                                .on_click(move |_, _, cx| {
                                    let at = editor_view.upgrade().map(|v| v.read(cx).editor.read(cx).cursor_position());
                                    let (line, column) = (at.map(|p| p.line + 1), at.map(|p| p.character + 1));
                                    let _ = editor_view.update(cx, |this, cx| this.flush(cx));
                                    editor::open_file_at(std::path::Path::new(&absolute), line, column, cx);
                                }),
                        )
                    })
                    .child({
                        let (absolute, path) = (absolute.clone(), path.clone());
                        let view = view.clone();
                        let can_comment = is_text;
                        let has_copy = copy.is_some();
                        let html = self.format == Format::Html;
                        Button::new("viewer-more").ghost().xsmall().icon(IconName::Ellipsis).named_tooltip("More actions").dropdown_menu(move |menu, _, _| {
                            let mut menu = menu;
                            if can_comment {
                                let view = view.clone();
                                menu = menu
                                    .item(PopupMenuItem::new("Comment on selected lines").icon(Lucide::MessageSquarePlus).on_click(
                                        move |_, window, cx| {
                                            let _ = view.update(cx, |this, cx| this.comment(&CommentOnSelection, window, cx));
                                        },
                                    ))
                                    .separator();
                            }
                            if html && let Some(absolute) = absolute.clone() {
                                let view = view.clone();
                                menu = menu.item(PopupMenuItem::new("Open in the preview browser").icon(IconName::Globe).on_click(
                                    move |_, _, cx| {
                                        let path = absolute.clone();
                                        let _ = view.update(cx, |this, cx| {
                                            this.flush(cx);
                                            cx.emit(FileViewerEvent::OpenInBrowser(path));
                                        });
                                    },
                                ));
                            }
                            if let Some(absolute) = absolute.clone() {
                                let reveal = absolute.clone();
                                let open_with = absolute.clone();
                                menu = menu
                                    .item(PopupMenuItem::new("Open with the default app").on_click(move |_, _, cx| {
                                        cx.open_with_system(std::path::Path::new(&open_with))
                                    }))
                                    .item(
                                        PopupMenuItem::new(format!("Reveal in {}", editor::file_manager()))
                                            .icon(IconName::FolderOpen)
                                            .on_click(move |_, _, cx| editor::reveal(std::path::Path::new(&reveal), cx)),
                                    )
                                    .item(PopupMenuItem::new("Copy path").icon(IconName::Copy).on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(absolute.clone()))
                                    }));
                            }
                            let (relative, mention, save_view) = (path.clone(), path.clone(), view.clone());
                            let mention_view = view.clone();
                            menu = menu
                                .item(PopupMenuItem::new("Copy relative path").on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(relative.clone()))
                                }))
                                .item(PopupMenuItem::new("Save a copy as…").icon(IconName::ArrowDown).on_click(move |_, window, cx| {
                                    let _ = save_view.update(cx, |this, cx| this.save_copy(window, cx));
                                }));
                            let _ = has_copy;
                            menu.separator().item(PopupMenuItem::new("Mention in composer").on_click(move |_, _, cx| {
                                let mention = mention.clone();
                                let _ = mention_view.update(cx, |_, cx| cx.emit(FileViewerEvent::Mention(mention)));
                            }))
                        })
                    })
                    .child(
                        Button::new("viewer-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .named_tooltip("Close the file (Esc)")
                            .on_click(cx.listener(|this, _, window, cx| this.close(&CloseViewer, window, cx))),
                    ),
            )
            .when_some(self.goto.clone(), |el, input| {
                el.child(
                    h_flex()
                        .flex_none()
                        .px_3()
                        .py_1p5()
                        .gap_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Go to line")
                        .child(Input::new(&input).xsmall().w(rems(10.))),
                )
            })
            .children(self.render_conflict(cx))
            .children(self.render_draft(cx))
            .child(div().flex_1().min_h_0().flex().flex_col().child(self.render_body(cx)))
            .children(self.render_status(cx))
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{:.1} MB", b / KB / KB)
    }
}

#[cfg(test)]
mod tests {
    use super::{format_size, lines_of};

    #[test]
    fn comments_take_the_lines_a_selection_covers() {
        let text = "one\ntwo\nthree\nfour";
        // Inside "two" to inside "three".
        assert_eq!(lines_of(text, 5..10), ((2, 3), "two\nthree".to_owned()));
        // A caret is its line.
        assert_eq!(lines_of(text, 1..1), ((1, 1), "one".to_owned()));
        // A selection ending at a line's start leaves that line out.
        assert_eq!(lines_of(text, 4..8), ((2, 2), "two".to_owned()));
        assert_eq!(lines_of(text, 14..99), ((4, 4), "four".to_owned()));
        assert_eq!(format_size(1536), "1.5 KB");
    }
}
