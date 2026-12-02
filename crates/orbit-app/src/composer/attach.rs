//! Attachments and context: files, images, large pastes, and context chips
//! (another thread, a terminal selection, a review comment, an element
//! picked in the preview).
//!
//! Everything the agent should read travels as an ordinary attachment: a
//! blob on the host, stored once by content hash, which the agent opens on
//! demand. Context chips are attachments whose mime carries an
//! `orbit-context=` parameter, so they survive drafts and restarts and the
//! composer can show them for what they are. Files and folders of the
//! workspace are not copied at all: they become `@` mentions the agent reads
//! from the workspace itself.
//!
//! Each attachment on its way shows its own progress (reading, preparing a
//! photo, storing) and, when it fails, why, with Retry and Remove.
//! Pictures are prepared first (`images`): HEIC becomes JPEG and large
//! photos are scaled down.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::input::InlineToken;
use gpui_kit::*;
use orbit_proto::*;

use super::{Composer, images, mention_token, trigger};

/// Pastes this large become a text attachment ("Insert as text" puts them
/// back); Ctrl+Shift+V always pastes inline.
pub const LARGE_PASTE: usize = 32 * 1024;

/// Something to put in front of the agent, from anywhere in the app.
#[derive(Clone, Debug)]
pub enum ContextChip {
    /// A file or folder, relative to the workspace or absolute: inserted as
    /// an `@` mention at the caret.
    Path(String),
    /// Another thread: its conversation, as a digest the agent can read.
    Thread { id: ThreadId, title: String },
    /// Output selected in a terminal (its "Add selection to composer").
    TerminalSelection { text: String, cwd: Option<String> },
    /// A comment on a line of a diff (review's "Add to composer").
    ReviewComment { path: String, line: Option<u32>, quote: String, comment: String },
    /// A pull request or issue (the thread's links, `@` in the composer).
    Link(ThreadLink),
    /// An element picked in the preview (Chrome): how to find it, its text
    /// and markup, and a picture of it, attached beside it as an image.
    PageElement { url: Option<String>, selector: String, text: String, html: String, crop: Option<Arc<[u8]>> },
    /// A screenshot of the preview or of a region of it: an image.
    PageScreenshot { url: Option<String>, png: Arc<[u8]> },
    /// Part of a reply cited into the message, with what the user says
    /// about it; the chip leads back to the reply.
    Citation { thread: ThreadId, item: ItemId, quote: String, comment: String },
    /// Another of the user's machines (`@` by name): its name and how it is
    /// reached, so the agent can hand work to it.
    Machine { name: String, detail: String },
    /// A screen recording of the preview, with the pointer: an animated GIF.
    PageRecording { url: Option<String>, gif: Arc<[u8]> },
    /// Marks drawn over the preview (strokes, boxes) with a note: the
    /// screenshot with the marks, and the note as text beside it.
    PageAnnotation { url: Option<String>, png: Arc<[u8]>, note: String },
    /// A SnapShot of another app's window: the image, and its app, title and
    /// (optionally) accessibility text beside it.
    WindowCapture { app: String, title: String, png: Arc<[u8]>, text: Option<String> },
}

/// What a context attachment is, from its mime's `orbit-context` parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextKind {
    Thread,
    Terminal,
    Comment,
    Paste,
    PullRequest,
    Issue,
    /// An element picked in the preview.
    Element,
    /// Part of a reply cited with a comment (`ContextChip::Citation`).
    Citation,
    /// Another machine of the user's (`ContextChip::Machine`).
    Machine,
}

impl ContextKind {
    pub fn label(self) -> &'static str {
        match self {
            ContextKind::Thread => "Thread",
            ContextKind::Terminal => "Terminal selection",
            ContextKind::Comment => "Review comment",
            ContextKind::Paste => "Pasted text",
            ContextKind::PullRequest => "Pull request",
            ContextKind::Issue => "Issue",
            ContextKind::Element => "Page element",
            ContextKind::Citation => "Quote",
            ContextKind::Machine => "Machine",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            ContextKind::Thread => "The other thread’s conversation, for the agent to read",
            ContextKind::Terminal => "The selected terminal output, for the agent to read",
            ContextKind::Comment => "Your comment on the diff, with the lines it is about",
            ContextKind::Paste => "A long paste, sent as a file",
            ContextKind::PullRequest => "The pull request’s address and title; the agent can read it with gh",
            ContextKind::Issue => "The issue’s address and title, for the agent to read",
            ContextKind::Element => "An element picked in the preview: its selector and markup, for the agent to read",
            ContextKind::Citation => "Part of a reply, with your comment on it. Click to go to the reply",
            ContextKind::Machine => "Another of your machines: its name and how to reach it, for the agent to hand work to",
        }
    }

    fn mime(self) -> &'static str {
        match self {
            ContextKind::Thread => orbit_core::engine::THREAD_DIGEST_MIME,
            ContextKind::Terminal => "text/markdown; orbit-context=terminal",
            ContextKind::Comment => "text/markdown; orbit-context=comment",
            ContextKind::Paste => "text/plain; orbit-context=paste",
            ContextKind::PullRequest => "text/markdown; orbit-context=pr",
            ContextKind::Issue => "text/markdown; orbit-context=issue",
            ContextKind::Element => "text/markdown; orbit-context=element",
            ContextKind::Citation => "text/markdown; orbit-context=citation",
            ContextKind::Machine => "text/markdown; orbit-context=machine",
        }
    }
}

pub fn context_kind(mime: &str) -> Option<ContextKind> {
    let value = mime.split(';').skip(1).find_map(|p| p.trim().strip_prefix("orbit-context="))?;
    Some(match value.trim() {
        "thread" => ContextKind::Thread,
        "terminal" => ContextKind::Terminal,
        "comment" => ContextKind::Comment,
        "paste" => ContextKind::Paste,
        "pr" => ContextKind::PullRequest,
        "issue" => ContextKind::Issue,
        "element" => ContextKind::Element,
        "citation" => ContextKind::Citation,
        "machine" => ContextKind::Machine,
        _ => return None,
    })
}

pub fn size_label(bytes: u64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.0} KB", b as f64 / 1024.0),
        b => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
    }
}

pub fn mime_for(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "md" | "txt" | "rs" | "ts" | "tsx" | "js" | "json" | "toml" | "yaml" | "yml" | "py" | "log" | "csv" => "text/plain",
        _ => "application/octet-stream",
    }
}

fn image_format(mime: &str) -> Option<ImageFormat> {
    Some(match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    })
}

/// A terminal selection as the agent reads it.
fn terminal_digest(text: &str, cwd: Option<&str>) -> String {
    let fence = if text.contains("```") { "````" } else { "```" };
    let place = cwd.map(|c| format!(" in `{c}`")).unwrap_or_default();
    format!("Terminal output selected{place}:\n\n{fence}\n{}\n{fence}\n", text.trim_end())
}

/// A review comment as the agent reads it.
/// The text beside an annotated screenshot: where it is from and the note.
fn annotation_digest(url: Option<&str>, image: &str, note: &str) -> String {
    let page = url.map(|u| format!(" of {u}")).unwrap_or_default();
    let mut out = format!("Annotated screenshot{page}: `{image}`, with the marks drawn in red.\n");
    if !note.trim().is_empty() {
        out.push('\n');
        out.push_str(note.trim());
        out.push('\n');
    }
    out
}

fn comment_digest(path: &str, line: Option<u32>, quote: &str, comment: &str) -> String {
    let at = line.map(|l| format!(", line {l}")).unwrap_or_default();
    let mut out = format!("Review comment on `{path}`{at}:\n\n");
    if !quote.trim().is_empty() {
        out.push_str("```\n");
        out.push_str(quote.trim_end());
        out.push_str("\n```\n\n");
    }
    out.push_str(comment.trim());
    out.push('\n');
    out
}

/// An attachment on its way: read, prepared and stored on the host.
pub(super) struct Pending {
    pub(super) id: u64,
    pub(super) name: String,
    pub(super) stage: Stage,
    /// How to try again after a failure.
    retry: Retry,
}

impl Pending {
    /// Debug builds: an attachment shown on its way, for screenshots.
    pub(super) fn debug(id: u64, name: String, stage: Stage) -> Self {
        Self { id, name, stage, retry: Retry::Bytes { mime: "text/plain".into(), data: Arc::default(), thumbnail: None } }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Stage {
    Reading,
    /// A photo being converted or scaled.
    Preparing,
    Storing,
    Failed(SharedString),
}

impl Stage {
    pub(super) fn label(&self) -> SharedString {
        match self {
            Stage::Reading => "Reading…".into(),
            Stage::Preparing => "Preparing the photo…".into(),
            Stage::Storing => "Storing…".into(),
            Stage::Failed(why) => why.clone(),
        }
    }
}

#[derive(Clone)]
enum Retry {
    Path(PathBuf),
    Bytes { mime: String, data: Arc<Vec<u8>>, thumbnail: Option<Arc<Image>> },
    Thread(ThreadId),
}

/// A pull request or issue as the agent reads it.
fn link_digest(link: &ThreadLink) -> String {
    let what = match link.kind {
        LinkKind::PullRequest => "Pull request",
        LinkKind::Issue => "Issue",
    };
    format!("{what} {}: {}\n{}\n", link.key, link.title, link.url)
}

/// An element picked in the preview as the agent reads it.
fn element_digest(url: Option<&str>, selector: &str, text: &str, html: &str, cropped: bool) -> String {
    let page = url.map(|u| format!(" on {u}")).unwrap_or_default();
    let mut out = format!("Element picked in the preview{page}:\n\nSelector: `{selector}`\n");
    let text = text.trim();
    if !text.is_empty() {
        out.push_str(&format!("Text: {}\n", text.replace('\n', " ")));
    }
    let fence = if html.contains("```") { "````" } else { "```" };
    out.push_str(&format!("\n{fence}html\n{}\n{fence}\n", html.trim_end()));
    if cropped {
        out.push_str("\nA picture of it is attached.\n");
    }
    out
}

/// A citation as the agent reads it: the quoted lines, then the comment.
pub(super) fn citation_digest(quote: &str, comment: &str) -> String {
    let mut out = String::from("Quoted from your earlier reply in this conversation:\n\n");
    for line in quote.trim().lines() {
        out.push_str(if line.trim().is_empty() { ">" } else { "> " });
        out.push_str(line);
        out.push('\n');
    }
    let comment = comment.trim();
    if !comment.is_empty() {
        out.push('\n');
        out.push_str(comment);
        out.push('\n');
    }
    out
}

/// A citation's quote and comment, read back from its digest
/// ([`citation_digest`]), so the comment can be edited on its chip.
pub(super) fn parse_citation_digest(digest: &str) -> (String, String) {
    let body = digest.strip_prefix("Quoted from your earlier reply in this conversation:\n\n").unwrap_or(digest);
    let mut quote = Vec::new();
    let mut rest = "";
    let mut at = 0;
    for line in body.split_inclusive('\n') {
        let text = line.trim_end_matches('\n');
        match text.strip_prefix('>') {
            Some(q) => quote.push(q.strip_prefix(' ').unwrap_or(q)),
            None => {
                rest = &body[at..];
                break;
            }
        }
        at += line.len();
    }
    (quote.join("\n"), rest.trim().to_owned())
}

/// The mime of a citation of `item` in `thread`: the chip finds its reply
/// from it (`citation_target`).
fn citation_mime(thread: ThreadId, item: ItemId) -> String {
    format!("{}; orbit-thread={}; orbit-item={}", ContextKind::Citation.mime(), thread.0, item.0)
}

/// The reply a citation's chip leads back to.
pub fn citation_target(mime: &str) -> Option<(ThreadId, ItemId)> {
    let param = |key: &str| {
        mime.split(';').skip(1).find_map(|p| p.trim().strip_prefix(key)?.strip_prefix('=')?.trim().parse::<u64>().ok())
    };
    Some((ThreadId(param("orbit-thread")?), ItemId(param("orbit-item")?)))
}

/// What a citation's chip is called: its first words.
fn citation_name(quote: &str) -> String {
    const MAX: usize = 40;
    let line = quote.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX {
        return format!("“{line}”");
    }
    let head: String = line.chars().take(MAX - 1).collect();
    format!("“{}…”", head.trim_end())
}

/// A machine as the agent reads it.
fn machine_digest(name: &str, detail: &str) -> String {
    let mut out = format!("Another of my machines: {name}.\n");
    if !detail.trim().is_empty() {
        out.push_str(&format!("How it is reached: {}\n", detail.trim()));
    }
    out.push_str("It runs Orbit, so work can be handed to it there (`orbit --host <address>`, or over SSH).\n");
    out
}

/// The title a context chip shows for an attachment named `name`: a picked
/// element by its selector, without the file's extension.
pub fn context_title(name: &str, kind: ContextKind) -> &str {
    match kind {
        ContextKind::Element => name.strip_suffix(".md").unwrap_or(name),
        _ => name,
    }
}

/// What a picked element's chip is called: its selector, short.
fn element_name(selector: &str) -> String {
    const MAX: usize = 60;
    let selector = selector.trim();
    if selector.chars().count() <= MAX {
        return selector.to_owned();
    }
    // The end is the element itself; keep it.
    let tail: String = selector.chars().rev().take(MAX - 1).collect::<Vec<_>>().into_iter().rev().collect();
    format!("…{tail}")
}

/// A picture's file name from the page it shows: `localhost-3000`.
fn page_stem(url: Option<&str>) -> String {
    let host = url
        .and_then(|u| orbit_browser::Url::parse(u).ok())
        .map(|u| orbit_browser::host_label(&u))
        .unwrap_or_else(|| "preview".into());
    file_stem(&host)
}

fn file_stem(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.chars().map(|c| if c.is_alphanumeric() || c == '.' || c == '-' { c } else { '-' }).collect()
}

impl Composer {
    /// Puts context in front of the agent: a mention at the caret, or a
    /// chip above the text. The API other features use ("Add to chat").
    pub fn add_context(&mut self, chip: ContextChip, window: &mut Window, cx: &mut Context<Self>) {
        match chip {
            ContextChip::Path(path) => self.insert_mention(&path, window, cx),
            ContextChip::Thread { id, title } => {
                let pending = self.begin_pending(title, Retry::Thread(id), Stage::Storing);
                self.export_thread(pending, id, cx);
            }
            ContextChip::TerminalSelection { text, cwd } => {
                let body = terminal_digest(&text, cwd.as_deref());
                self.store_bytes("terminal-selection.md".into(), ContextKind::Terminal.mime().into(), body.into_bytes(), None, cx);
            }
            ContextChip::ReviewComment { path, line, quote, comment } => {
                let body = comment_digest(&path, line, &quote, &comment);
                let name = match line {
                    Some(l) => format!("comment-{}-L{l}.md", file_stem(&path)),
                    None => format!("comment-{}.md", file_stem(&path)),
                };
                self.store_bytes(name, ContextKind::Comment.mime().into(), body.into_bytes(), None, cx);
            }
            ContextChip::Link(link) => {
                let kind = match link.kind {
                    LinkKind::PullRequest => ContextKind::PullRequest,
                    LinkKind::Issue => ContextKind::Issue,
                };
                let name = format!("{} {}", link.key, link.title);
                self.store_bytes(name, kind.mime().into(), link_digest(&link).into_bytes(), None, cx);
            }
            ContextChip::PageElement { url, selector, text, html, crop } => {
                let body = element_digest(url.as_deref(), &selector, &text, &html, crop.is_some());
                let name = element_name(&selector);
                self.store_bytes(format!("{name}.md"), ContextKind::Element.mime().into(), body.into_bytes(), None, cx);
                if let Some(png) = crop {
                    self.store_png(format!("{name}.png"), &png, cx);
                }
            }
            ContextChip::PageScreenshot { url, png } => {
                let name = format!("screenshot-{}.png", page_stem(url.as_deref()));
                self.store_png(name, &png, cx);
            }
            ContextChip::Citation { thread, item, quote, comment } => {
                self.remember_citation(&quote, &comment);
                let body = citation_digest(&quote, &comment);
                self.store_bytes(citation_name(&quote), citation_mime(thread, item), body.into_bytes(), None, cx);
            }
            ContextChip::Machine { name, detail } => {
                let body = machine_digest(&name, &detail);
                self.store_bytes(name, ContextKind::Machine.mime().into(), body.into_bytes(), None, cx);
            }
            ContextChip::WindowCapture { app, title, png, text } => {
                let name = if app.trim().is_empty() { "window".to_owned() } else { file_stem(&app) };
                let stem = format!("snapshot-{name}");
                let image = format!("{stem}.png");
                let body = crate::snapshot::digest(&app, &title, &image, text.as_deref());
                self.store_png(image, &png, cx);
                self.store_bytes(format!("{stem}.md"), ContextKind::Comment.mime().into(), body.into_bytes(), None, cx);
            }
            ContextChip::PageAnnotation { url, png, note } => {
                let stem = format!("annotation-{}", page_stem(url.as_deref()));
                let image = format!("{stem}.png");
                let body = annotation_digest(url.as_deref(), &image, &note);
                self.store_png(image, &png, cx);
                self.store_bytes(format!("{stem}.md"), ContextKind::Comment.mime().into(), body.into_bytes(), None, cx);
            }
            ContextChip::PageRecording { url, gif } => {
                let name = format!("recording-{}.gif", page_stem(url.as_deref()));
                let thumbnail = Arc::new(Image::from_bytes(ImageFormat::Gif, gif.to_vec()));
                self.store_bytes(name, "image/gif".into(), gif.to_vec(), Some(thumbnail), cx);
            }
        }
    }

    /// A PNG from the preview, attached as an image with its thumbnail.
    pub(super) fn store_png(&mut self, name: String, png: &[u8], cx: &mut Context<Self>) {
        let thumbnail = Arc::new(Image::from_bytes(ImageFormat::Png, png.to_vec()));
        self.store_bytes(name, "image/png".into(), png.to_vec(), Some(thumbnail), cx);
    }

    /// Inserts `@path` at the caret as a token.
    fn insert_mention(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = trigger::mention_text(path);
        let token: InlineToken = mention_token(path, &text);
        let caret = self.input.read(cx).cursor();
        // Keep a space between the mention and a word before it.
        let value = self.input.read(cx).value();
        if caret > 0 && !value[..caret].ends_with(char::is_whitespace) {
            self.input.update(cx, |input, cx| input.insert(" ", window, cx));
        }
        let caret = self.input.read(cx).cursor();
        self.insert_token(caret..caret, token, window, cx);
        self.on_text_changed(cx);
    }

    /// The folder the agent works in, when this client can see it.
    fn workspace_root(&self, cx: &App) -> Option<PathBuf> {
        let state = self.app.read(cx).state();
        let (worktree, project) = match self.thread_id().and_then(|id| state.threads.get(&id)) {
            Some(thread) => (thread.workspace.worktree.clone(), thread.project),
            None => (None, self.project),
        };
        worktree
            .or_else(|| project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.path.clone()))
            .map(PathBuf::from)
    }

    pub(super) fn attach_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let _ = this.update(cx, |this, cx| this.attach_paths(paths, cx));
        })
        .detach();
    }

    /// Attach's Folder…: a folder's path goes in as a mention (relative
    /// inside the workspace, absolute outside it); nothing is uploaded, the
    /// agent reads the folder where it is.
    pub(super) fn attach_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let root = this.workspace_root(cx);
                for path in paths {
                    let mention = folder_mention(&path, root.as_deref());
                    this.add_context(ContextChip::Path(mention), window, cx);
                }
                this.focus_input_now(window, cx);
            });
        })
        .detach();
    }

    /// Dropped files and folders: what is in the workspace becomes a
    /// mention (the agent reads the live file), images and outside files are
    /// attached, outside folders are mentioned by absolute path.
    pub(crate) fn drop_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.workspace_root(cx);
        let mut attach = Vec::new();
        for path in paths {
            let is_dir = path.is_dir();
            let is_image = image_format(mime_for(&path.to_string_lossy())).is_some();
            let relative = root.as_deref().and_then(|root| relative_to(&path, root));
            match (relative, is_dir, is_image) {
                (_, false, true) => attach.push(path),
                (Some(rel), dir, _) => {
                    self.add_context(ContextChip::Path(if dir { format!("{rel}/") } else { rel }), window, cx)
                }
                (None, true, _) => self.add_context(ContextChip::Path(format!("{}/", path.display())), window, cx),
                (None, false, false) => attach.push(path),
            }
        }
        if !attach.is_empty() {
            self.attach_paths(attach, cx);
        }
        Composer::focus_input_now(self, window, cx);
    }

    /// Attaches files from disk (picker, drop, pasted files). Folders are
    /// skipped: agents read the project directly.
    pub fn attach_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let mime = mime_for(&name).to_owned();
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            // Photos are checked once prepared: scaling usually brings them
            // under the image limit.
            let limit_mime = if is_image_mime(&mime) { "application/octet-stream" } else { mime.as_str() };
            if let Err(err) = validate_attachment(&name, limit_mime, size) {
                self.attach_error = Some(err.into());
                cx.notify();
                continue;
            }
            if self.attachments.len() + self.attaching() >= MAX_ATTACHMENTS {
                self.attach_error = Some(format!("A message can carry up to {MAX_ATTACHMENTS} attachments.").into());
                cx.notify();
                return;
            }
            let pending = self.begin_pending(name, Retry::Path(path.clone()), Stage::Reading);
            self.read_path(pending, path, cx);
        }
    }

    fn read_path(&mut self, pending: u64, path: PathBuf, cx: &mut Context<Self>) {
        let read = cx.background_spawn(async move { std::fs::read(&path) });
        cx.spawn(async move |this, cx| {
            let data = read.await;
            let _ = this.update(cx, |this, cx| {
                let Some(name) = this.pending_name(pending) else { return };
                match data {
                    Ok(data) => {
                        let mime = mime_for(&name).to_owned();
                        this.prepare_and_store(pending, name, mime, data, cx);
                    }
                    Err(err) => this.fail_pending(pending, format!("Couldn’t read “{name}”: {err}"), cx),
                }
            });
        })
        .detach();
    }

    /// Pictures are converted and scaled off the UI thread, then stored;
    /// anything else is stored as it is.
    fn prepare_and_store(&mut self, pending: u64, name: String, mime: String, data: Vec<u8>, cx: &mut Context<Self>) {
        if image_format(&mime).is_none() && !images::is_heic(&name, &mime) {
            self.store_pending(pending, name, mime, data, None, cx);
            return;
        }
        self.set_stage(pending, Stage::Preparing, cx);
        let prepared = cx.background_spawn(async move {
            let prepared = images::prepare(name, mime, data);
            let thumbnail =
                image_format(&prepared.mime).map(|format| Arc::new(Image::from_bytes(format, prepared.data.clone())));
            (prepared, thumbnail)
        });
        cx.spawn(async move |this, cx| {
            let (prepared, thumbnail) = prepared.await;
            let _ = this.update(cx, |this, cx| {
                if this.pending_name(pending).is_none() {
                    return; // removed meanwhile
                }
                if let Some(note) = prepared.note {
                    this.attach_error = Some(note.into());
                }
                this.store_pending(pending, prepared.name, prepared.mime, prepared.data, thumbnail, cx);
            });
        })
        .detach();
    }

    /// Stores bytes in the blob store (once per content) and attaches them.
    fn store_bytes(&mut self, name: String, mime: String, data: Vec<u8>, thumbnail: Option<Arc<Image>>, cx: &mut Context<Self>) {
        if self.attachments.len() + self.attaching() >= MAX_ATTACHMENTS {
            self.attach_error = Some(format!("A message can carry up to {MAX_ATTACHMENTS} attachments.").into());
            cx.notify();
            return;
        }
        let retry = Retry::Bytes { mime: mime.clone(), data: Arc::new(data.clone()), thumbnail: thumbnail.clone() };
        let pending = self.begin_pending(name.clone(), retry, Stage::Storing);
        self.store_pending(pending, name, mime, data, thumbnail, cx);
    }

    fn store_pending(
        &mut self,
        pending: u64,
        name: String,
        mime: String,
        data: Vec<u8>,
        thumbnail: Option<Arc<Image>>,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = validate_attachment(&name, &mime, data.len() as u64) {
            self.remove_pending(pending, cx);
            self.attach_error = Some(err.into());
            cx.notify();
            return;
        }
        // What a retry stores: these bytes, prepared already.
        if let Some(p) = self.pending.iter_mut().find(|p| p.id == pending) {
            p.name = name.clone();
            p.retry = Retry::Bytes { mime: mime.clone(), data: Arc::new(data.clone()), thumbnail: thumbnail.clone() };
        }
        self.set_stage(pending, Stage::Storing, cx);
        let pasted = (context_kind(&mime) == Some(ContextKind::Paste)).then(|| String::from_utf8_lossy(&data).into_owned());
        let task = self.app.update(cx, |app, cx| app.call(Command::PutBlob { name, mime, data }, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.pending_name(pending).is_none() {
                    return; // removed meanwhile
                }
                match result {
                    Ok(Reply::Blob(attachment)) => {
                        this.remove_pending(pending, cx);
                        if let Some(thumbnail) = thumbnail {
                            this.thumbnails.insert(attachment.hash.clone(), thumbnail);
                        }
                        if let Some(text) = pasted {
                            this.pasted.insert(attachment.hash.clone(), text.into());
                        }
                        this.push_attachment(attachment, cx);
                    }
                    Ok(_) => this.remove_pending(pending, cx),
                    Err(err) => this.fail_pending(pending, err, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn export_thread(&mut self, pending: u64, thread: ThreadId, cx: &mut Context<Self>) {
        let task = self.app.update(cx, |app, cx| app.call(Command::ExportThread { thread }, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(title) = this.pending_name(pending) else { return };
                match result {
                    Ok(Reply::Blob(attachment)) => {
                        this.remove_pending(pending, cx);
                        this.push_attachment(attachment, cx);
                    }
                    Ok(_) => this.remove_pending(pending, cx),
                    Err(err) => this.fail_pending(pending, format!("Couldn’t add “{title}”: {err}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ── Attachments on their way ─────────────────────────────────────────

    /// Attachments still on their way (failed ones excluded).
    pub(super) fn attaching(&self) -> usize {
        self.pending.iter().filter(|p| !matches!(p.stage, Stage::Failed(_))).count()
    }

    fn begin_pending(&mut self, name: String, retry: Retry, stage: Stage) -> u64 {
        self.next_pending += 1;
        let id = self.next_pending;
        self.pending.push(Pending { id, name, stage, retry });
        self.attach_error = None;
        id
    }

    fn pending_name(&self, id: u64) -> Option<String> {
        self.pending.iter().find(|p| p.id == id).map(|p| p.name.clone())
    }

    fn set_stage(&mut self, id: u64, stage: Stage, cx: &mut Context<Self>) {
        if let Some(p) = self.pending.iter_mut().find(|p| p.id == id) {
            p.stage = stage;
            cx.notify();
        }
    }

    fn fail_pending(&mut self, id: u64, why: String, cx: &mut Context<Self>) {
        self.set_stage(id, Stage::Failed(why.into()), cx);
    }

    pub(super) fn remove_pending(&mut self, id: u64, cx: &mut Context<Self>) {
        self.pending.retain(|p| p.id != id);
        cx.notify();
    }

    /// Tries a failed attachment again from where it failed.
    pub(super) fn retry_pending(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(p) = self.pending.iter().find(|p| p.id == id) else { return };
        let (name, retry) = (p.name.clone(), p.retry.clone());
        match retry {
            Retry::Path(path) => {
                self.set_stage(id, Stage::Reading, cx);
                self.read_path(id, path, cx);
            }
            Retry::Bytes { mime, data, thumbnail } => {
                self.store_pending(id, name, mime, Arc::unwrap_or_clone(data), thumbnail, cx)
            }
            Retry::Thread(thread) => {
                self.set_stage(id, Stage::Storing, cx);
                self.export_thread(id, thread, cx);
            }
        }
    }

    fn push_attachment(&mut self, attachment: Attachment, cx: &mut Context<Self>) {
        if !self.attachments.iter().any(|a| a.hash == attachment.hash) {
            self.attachments.push(attachment);
            self.schedule_draft_save(cx);
        }
    }

    /// Images and files on the clipboard become attachments; a very long
    /// text paste becomes a text attachment; other text pastes normally.
    /// Returns whether the paste was handled here.
    pub(super) fn paste(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut handled = false;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    handled = true;
                    if self.attachments.len() + self.attaching() >= MAX_ATTACHMENTS {
                        self.attach_error =
                            Some(format!("A message can carry up to {MAX_ATTACHMENTS} attachments.").into());
                        cx.notify();
                        continue;
                    }
                    let (ext, mime) = match image.format {
                        ImageFormat::Png => ("png", "image/png"),
                        ImageFormat::Jpeg => ("jpg", "image/jpeg"),
                        ImageFormat::Webp => ("webp", "image/webp"),
                        ImageFormat::Gif => ("gif", "image/gif"),
                        _ => ("png", "image/png"),
                    };
                    let n = self.attachments.len() + self.pending.len() + 1;
                    let name = format!("pasted-image-{n}.{ext}");
                    let retry = Retry::Bytes { mime: mime.into(), data: Arc::new(image.bytes.clone()), thumbnail: None };
                    let pending = self.begin_pending(name.clone(), retry, Stage::Preparing);
                    self.prepare_and_store(pending, name, mime.into(), image.bytes.clone(), cx);
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    self.attach_paths(paths.paths().to_vec(), cx);
                    handled = true;
                }
                ClipboardEntry::String(text) if text.text().len() >= LARGE_PASTE => {
                    let text = text.text();
                    let n = self.attachments.iter().filter(|a| context_kind(&a.mime) == Some(ContextKind::Paste)).count() + 1;
                    let name = format!("pasted-text-{n}.txt");
                    self.store_bytes(name, ContextKind::Paste.mime().into(), text.as_bytes().to_vec(), None, cx);
                    handled = true;
                }
                // A copied thread link (Copy thread reference) is a chip.
                ClipboardEntry::String(text) if self.paste_thread_links(text.text(), cx) => handled = true,
                // Chips from another draft, and `@` mentions, come back as
                // chips; model mentions become chips once the text is in.
                ClipboardEntry::String(text) => {
                    let models = text.text().contains("model:");
                    if self.paste_text(text, window, cx) {
                        handled = true;
                        if models {
                            self.chip_pasted_mentions(cx);
                        }
                    } else {
                        self.chip_after_paste |= text.text().contains('@') || models;
                    }
                }
            }
        }
        handled
    }

    /// A paste that is only thread links (`orbit://thread/<id>`, as Copy
    /// thread reference makes): each thread this host has becomes a thread
    /// chip. Returns whether the paste was taken.
    fn paste_thread_links(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let Some(ids) = pasted_thread_links(text) else { return false };
        let state = self.app.read(cx).state();
        let threads: Option<Vec<(ThreadId, String)>> = ids
            .iter()
            .map(|id| {
                let id = id.parse::<ThreadId>().ok()?;
                state.threads.get(&id).map(|t| (id, crate::thread::display_title(t).to_owned()))
            })
            .collect();
        // A link to a thread this host doesn't have stays text.
        let Some(threads) = threads else { return false };
        for (id, title) in threads {
            let pending = self.begin_pending(title, Retry::Thread(id), Stage::Storing);
            self.export_thread(pending, id, cx);
        }
        true
    }

    /// Ctrl+Shift+V: the clipboard's text inline, however long.
    pub(super) fn paste_as_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        self.input.update(cx, |input, cx| input.insert(text, window, cx));
        self.on_text_changed(cx);
    }

    /// Puts a long paste that became an attachment back into the text.
    pub(super) fn inline_pasted(&mut self, hash: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.pasted.remove(hash) else { return };
        self.attachments.retain(|a| a.hash != hash);
        self.input.update(cx, |input, cx| {
            input.insert(text, window, cx);
            input.focus(window, cx);
        });
        self.on_text_changed(cx);
    }

    fn focus_input_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }
}

/// The thread ids of a paste made only of thread links, or `None`.
fn pasted_thread_links(text: &str) -> Option<Vec<String>> {
    let ids: Vec<String> = text
        .split_whitespace()
        .map(|word| {
            let rest = word.strip_prefix("orbit://thread/")?;
            let id = rest.split(['?', '#']).next()?.trim_end_matches('/');
            (!id.is_empty() && !id.contains('/')).then(|| id.to_owned())
        })
        .collect::<Option<_>>()?;
    (!ids.is_empty()).then_some(ids)
}

/// How a picked folder is mentioned: relative inside the workspace,
/// absolute outside it, with a trailing `/` either way.
fn folder_mention(path: &Path, root: Option<&Path>) -> String {
    match root.and_then(|root| relative_to(path, root)) {
        Some(rel) => format!("{rel}/"),
        None => format!("{}/", path.display().to_string().trim_end_matches(['/', '\\'])),
    }
}

/// `path` relative to `root`, `/`-separated, if it is inside it.
fn relative_to(path: &Path, root: &Path) -> Option<String> {
    let path = dunce_like(path);
    let root = dunce_like(root);
    let rel = path.strip_prefix(&root).ok()?;
    let rel = rel.to_string_lossy().replace('\\', "/");
    (!rel.is_empty()).then_some(rel)
}

/// Case-folded on Windows, where `C:\Repo` and `c:\repo` are one folder.
fn dunce_like(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if cfg!(windows) { PathBuf::from(s.to_lowercase()) } else { PathBuf::from(s) }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        ContextKind, annotation_digest, citation_digest, citation_mime, parse_citation_digest, citation_name, citation_target, comment_digest, machine_digest, context_kind, context_title, element_digest, element_name, file_stem, link_digest, mime_for,
        page_stem, relative_to, size_label, terminal_digest,
    };

    #[test]
    fn annotations_name_their_image_and_carry_the_note() {
        assert_eq!(
            annotation_digest(Some("http://localhost:3000/"), "annotation-localhost.png", " The header overlaps \n"),
            "Annotated screenshot of http://localhost:3000/: `annotation-localhost.png`, with the marks drawn in red.\n\nThe header overlaps\n"
        );
        assert_eq!(annotation_digest(None, "a.png", ""), "Annotated screenshot: `a.png`, with the marks drawn in red.\n");
    }

    #[test]
    fn context_kinds_ride_in_the_mime() {
        assert_eq!(context_kind(orbit_core::engine::THREAD_DIGEST_MIME), Some(ContextKind::Thread));
        assert_eq!(context_kind(ContextKind::Paste.mime()), Some(ContextKind::Paste));
        assert_eq!(context_kind("text/plain"), None);
        assert_eq!(context_kind("text/plain; charset=utf-8"), None);
    }

    #[test]
    fn digests_read_well() {
        let t = terminal_digest("error: oops\n", Some("/repo"));
        assert_eq!(t, "Terminal output selected in `/repo`:\n\n```\nerror: oops\n```\n");
        assert!(terminal_digest("has ``` inside", None).contains("````"));
        let c = comment_digest("src/a.rs", Some(12), "let x = 1;", "Use a constant.");
        assert_eq!(c, "Review comment on `src/a.rs`, line 12:\n\n```\nlet x = 1;\n```\n\nUse a constant.\n");
        assert_eq!(file_stem("src/my file.rs"), "my-file.rs");
        let pr = orbit_proto::ThreadLink {
            kind: orbit_proto::LinkKind::PullRequest,
            url: "https://github.com/o/r/pull/12".into(),
            key: "#12".into(),
            title: "Fix the login redirect".into(),
            manual: false,
        };
        assert_eq!(link_digest(&pr), "Pull request #12: Fix the login redirect\nhttps://github.com/o/r/pull/12\n");
        for kind in [ContextKind::PullRequest, ContextKind::Issue, ContextKind::Element] {
            assert_eq!(context_kind(kind.mime()), Some(kind));
        }
    }

    #[test]
    fn citations_quote_the_reply_and_lead_back_to_it() {
        use orbit_proto::{ItemId, ThreadId};
        let digest = citation_digest("First line\n\nSecond line\n", " Why this? ");
        assert_eq!(digest, "Quoted from your earlier reply in this conversation:\n\n> First line\n>\n> Second line\n\nWhy this?\n");
        assert!(!citation_digest("x", "  ").ends_with("\n\n"), "no comment, no empty paragraph");
        assert_eq!(parse_citation_digest(&digest), ("First line\n\nSecond line".to_owned(), "Why this?".to_owned()));
        let multi = citation_digest("> nested\nplain", "Line one\n> not a quote");
        assert_eq!(parse_citation_digest(&multi), ("> nested\nplain".to_owned(), "Line one\n> not a quote".to_owned()));
        assert_eq!(parse_citation_digest(&citation_digest("only", "")), ("only".to_owned(), String::new()));
        let mime = citation_mime(ThreadId(4), ItemId(77));
        assert_eq!(context_kind(&mime), Some(ContextKind::Citation));
        assert_eq!(citation_target(&mime), Some((ThreadId(4), ItemId(77))));
        assert_eq!(citation_target(ContextKind::Machine.mime()), None);
        assert_eq!(citation_name("Use   the\nv2 API"), "“Use the v2 API”");
        assert_eq!(citation_name(&"word ".repeat(20)).chars().count(), 42);
        assert_eq!(context_kind(ContextKind::Machine.mime()), Some(ContextKind::Machine));
        assert!(machine_digest("Build box", "SSH dev@box").contains("How it is reached: SSH dev@box"));
    }

    #[test]
    fn picked_elements_read_well_and_have_short_names() {
        let digest = element_digest(Some("http://localhost:3000/"), "#go", " Go\nnow ", "<button id=\"go\">Go</button>", true);
        assert_eq!(
            digest,
            "Element picked in the preview on http://localhost:3000/:\n\nSelector: `#go`\nText: Go now\n\n```html\n<button id=\"go\">Go</button>\n```\n\nA picture of it is attached.\n"
        );
        let bare = element_digest(None, "div > p", "", "<p>```</p>", false);
        assert!(bare.starts_with("Element picked in the preview:\n"));
        assert!(bare.contains("````html"), "a fence inside the markup gets a longer one");
        assert!(!bare.contains("Text:") && !bare.contains("picture"));
        assert_eq!(element_name("#go"), "#go");
        let long = format!("main > {} > button.primary", "div".repeat(30));
        let name = element_name(&long);
        assert_eq!(name.chars().count(), 60);
        assert!(name.starts_with('…') && name.ends_with("button.primary"));
        assert_eq!(page_stem(Some("http://localhost:3000/app")), "localhost-3000");
        assert_eq!(page_stem(None), "preview");
        assert_eq!(context_title("#go.md", ContextKind::Element), "#go");
        assert_eq!(context_title("terminal-selection.md", ContextKind::Terminal), "terminal-selection.md");
    }

    #[test]
    fn a_paste_of_thread_links_is_read_as_threads() {
        assert_eq!(super::pasted_thread_links(" orbit://thread/thr_1 \n"), Some(vec!["thr_1".to_owned()]));
        assert_eq!(
            super::pasted_thread_links("orbit://thread/thr_1/ orbit://thread/thr_2?prompt=x"),
            Some(vec!["thr_1".to_owned(), "thr_2".to_owned()])
        );
        assert_eq!(super::pasted_thread_links("see orbit://thread/thr_1"), None, "words around it: text");
        assert_eq!(super::pasted_thread_links(""), None);
    }

    #[test]
    fn picked_folders_are_mentioned_relative_inside_the_workspace() {
        let root = Path::new("/home/me/repo");
        assert_eq!(super::folder_mention(Path::new("/home/me/repo/src/engine"), Some(root)), "src/engine/");
        assert_eq!(super::folder_mention(Path::new("/home/me/other/"), Some(root)), "/home/me/other/");
        assert_eq!(super::folder_mention(Path::new("/tmp/x"), None), "/tmp/x/");
    }

    #[test]
    fn paths_inside_the_workspace_become_relative() {
        let root = Path::new("/home/me/repo");
        assert_eq!(relative_to(Path::new("/home/me/repo/src/main.rs"), root).as_deref(), Some("src/main.rs"));
        assert_eq!(relative_to(Path::new("/home/me/other/x.rs"), root), None);
        assert_eq!(relative_to(root, root), None);
        assert_eq!(size_label(512), "512 B");
        assert_eq!(size_label(48 * 1024), "48 KB");
        assert_eq!(mime_for("shot.PNG"), "image/png");
    }
}
