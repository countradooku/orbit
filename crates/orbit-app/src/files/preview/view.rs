//! The preview of one file's bytes: [`FilePreview`].
//!
//! It works out the [`Format`], parses off the UI thread, asks for a
//! password when the file has one, and draws the result. Its toolbar
//! ([`FilePreview::render_toolbar`]) holds what applies to the file: the
//! rendered/source switch, word wrap, Copy contents and the PDF zoom; the
//! owner places it (the attachment dialog under its title, the file viewer
//! in its header).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::archive::{self, ArchiveEntry, EntryError, Listing};
use super::audio::{self, Clip, Player};
use super::notebook::{self, CellOutput, Notebook, NotebookCell};
use super::office::{self, OfficeError};
use super::pdf::{PdfDocument, PdfError};
use super::table::{self, Table};
use super::{Format, format_of, hex_lines};
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

/// Shown above a text file whose bytes are not all UTF-8.
pub const NOT_UTF8_NOTICE: &str = "This file is not UTF-8 text: bytes Orbit can’t read show as \u{FFFD}. Open it in another app to see them.";
/// Bytes of a binary file shown as hex.
const HEX_BYTES: usize = 64 * 1024;
/// PDF pages kept drawn; farther ones are let go and drawn again when
/// scrolled back to.
const PAGES_KEPT: usize = 12;
/// Zoom steps of a PDF.
const ZOOMS: [f32; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0];

pub enum FilePreviewEvent {
    /// Open the (HTML) file in the preview browser.
    OpenInBrowser,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Rendered,
    Source,
}

/// What is shown.
enum Shown {
    Loading,
    Failed(String),
    /// Waiting for a password; `wrong` after one that didn't open it.
    Locked { input: Entity<InputState>, wrong: bool },
    /// Text: the source editor, and the rendered view for kinds with one.
    Text,
    Markdown(SharedString),
    Table(Arc<Table>),
    Sheets(Vec<(String, Arc<Table>)>),
    Notebook(Arc<Notebook>, Arc<Vec<Vec<Option<Arc<Image>>>>>, ListState),
    Image(Arc<Image>),
    Pdf(Arc<PdfDocument>, ListState),
    Archive(Arc<Listing>),
    Font { family: SharedString, glyphs: u16 },
    Audio(Arc<Clip>),
    Video(Entity<crate::video::VideoPlayer>),
    Binary(Arc<Vec<String>>),
}

/// What a parse on the background produced.
enum Parsed {
    Markdown(String),
    Table(Table),
    Sheets(Vec<(String, Arc<Table>)>),
    Notebook(Notebook),
    Svg(String),
    Pdf(PdfDocument),
    Archive(Listing),
    Font(String, u16),
    Audio(Clip),
    /// The video, written to a file the system's player reads.
    Video(std::path::PathBuf),
    Locked { wrong: bool },
    Failed(String),
}

pub struct FilePreview {
    name: String,
    format: Format,
    bytes: Option<Arc<[u8]>>,
    text: SharedString,
    shown: Shown,
    mode: Mode,
    wrap: bool,
    source: Option<Entity<EditorState>>,
    password: Option<String>,
    sheet: usize,
    zoom: f32,
    pages: HashMap<usize, Arc<RenderImage>>,
    /// Pages in the order they were drawn, oldest first.
    page_order: Vec<usize>,
    pending: HashSet<usize>,
    stale: Vec<Arc<RenderImage>>,
    player: Option<Player>,
    player_error: Option<String>,
    /// An archive entry open on its own, with its name.
    entry: Option<(String, Entity<FilePreview>)>,
    entry_lock: Option<(usize, Entity<InputState>, bool)>,
    entry_error: Option<String>,
    /// HTML can open in the preview browser (a workspace file).
    browser: bool,
    /// The parent shows the source itself (the file viewer's editor).
    rendered_only: bool,
    /// A text file whose bytes held invalid UTF-8, shown with U+FFFD.
    not_utf8: bool,
    hex: UniformListScrollHandle,
    tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FilePreviewEvent> for FilePreview {}

impl FilePreview {
    /// A preview that waits for its bytes ([`FilePreview::set_bytes`]).
    pub fn loading(name: impl Into<String>, cx: &mut Context<Self>) -> Self {
        let name = name.into();
        let format = format_of(&name, &[]);
        cx.on_release(|this: &mut Self, cx| {
            for image in this.pages.drain().map(|(_, i)| i).chain(this.stale.drain(..)) {
                cx.drop_image(image, None);
            }
        })
        .detach();
        Self {
            name,
            format,
            bytes: None,
            text: SharedString::default(),
            shown: Shown::Loading,
            mode: if format.rendered_label().is_some() { Mode::Rendered } else { Mode::Source },
            wrap: false,
            source: None,
            password: None,
            sheet: 0,
            zoom: 1.0,
            pages: HashMap::new(),
            page_order: Vec::new(),
            pending: HashSet::new(),
            stale: Vec::new(),
            player: None,
            player_error: None,
            entry: None,
            entry_lock: None,
            entry_error: None,
            browser: false,
            rendered_only: false,
            not_utf8: false,
            hex: UniformListScrollHandle::new(),
            tick: Task::ready(()),
            _subscriptions: Vec::new(),
        }
    }

    /// A preview of `bytes`, named `name`.
    pub fn new(name: impl Into<String>, bytes: Arc<[u8]>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self::loading(name, cx);
        this.set_bytes(bytes, window, cx);
        this
    }

    /// Lets HTML open in the preview browser.
    pub fn with_browser(mut self) -> Self {
        self.browser = true;
        self
    }

    /// Shows only the rendered view of a text file (its owner shows the
    /// source).
    pub fn rendered_only(mut self) -> Self {
        self.rendered_only = true;
        self.mode = Mode::Rendered;
        self
    }

    /// The file couldn't be read.
    pub fn fail(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.shown = Shown::Failed(message.into());
        cx.notify();
    }

    pub fn set_bytes(&mut self, bytes: Arc<[u8]>, window: &mut Window, cx: &mut Context<Self>) {
        self.format = format_of(&self.name, &bytes[..bytes.len().min(8 * 1024)]);
        if self.format.rendered_label().is_none() || self.rendered_only {
            self.mode = if self.format.rendered_label().is_some() { Mode::Rendered } else { Mode::Source };
        }
        self.bytes = Some(bytes);
        self.start(window, cx);
    }

    fn extension(&self) -> String {
        self.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
    }

    /// Parses the bytes for the format, on the background where it costs.
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes) = self.bytes.clone() else { return };
        let format = self.format;
        self.not_utf8 = false;
        if format.is_text() {
            self.not_utf8 = std::str::from_utf8(&bytes).is_err();
            self.text = String::from_utf8_lossy(&bytes).into_owned().into();
            if !self.rendered_only {
                let (language, text, wrap) = (format.language(), self.text.clone(), self.wrap);
                let editor = cx.new(|cx| EditorState::new(window, cx).language(language).line_number(true).soft_wrap(wrap));
                editor.update(cx, |state, cx| {
                    state.set_readonly(true, cx);
                    state.set_value(text, window, cx);
                });
                self.source = Some(editor);
            }
            self.shown = Shown::Text;
        }
        let password = self.password.clone();
        let extension = self.extension();
        let text = self.text.clone();
        let parse: Option<Box<dyn FnOnce() -> Parsed + Send>> = match format {
            Format::Code(_) | Format::Markdown | Format::Html => None,
            Format::Table { separator } => Some(Box::new(move || Parsed::Table(table::parse_table(&text, separator)))),
            Format::Notebook => Some(Box::new(move || match notebook::parse(&text) {
                Ok(notebook) => Parsed::Notebook(notebook),
                Err(message) => Parsed::Failed(message),
            })),
            Format::Mermaid => Some(Box::new(move || match super::mermaid_svg(&text) {
                Ok(svg) => Parsed::Svg(svg),
                Err(message) => Parsed::Failed(message),
            })),
            Format::Svg => {
                self.shown = Shown::Text;
                None
            }
            Format::Image(image_format) => {
                self.shown = Shown::Image(Arc::new(Image::from_bytes(image_format, bytes.to_vec())));
                None
            }
            Format::Binary => {
                self.shown = Shown::Binary(Arc::new(hex_lines(&bytes, HEX_BYTES)));
                None
            }
            Format::Pdf => Some(Box::new(move || match PdfDocument::open(bytes, password) {
                Ok(doc) => Parsed::Pdf(doc),
                Err(PdfError::Password { wrong }) => Parsed::Locked { wrong },
                Err(PdfError::Invalid(message)) => Parsed::Failed(message),
            })),
            Format::Word | Format::Slides | Format::Epub | Format::Sheet => Some(Box::new(move || {
                // An encrypted package is a compound file; a workbook may
                // also be an old binary one, which calamine reads as it is.
                let encrypted = office::is_compound(&bytes) && (format != Format::Sheet || password.is_some());
                let package = if encrypted {
                    match office::decrypt(&bytes, password.as_deref().unwrap_or("")) {
                        Ok(plain) => std::borrow::Cow::Owned(plain),
                        Err(OfficeError::Password { wrong }) => return Parsed::Locked { wrong },
                        Err(OfficeError::Invalid(message)) => return Parsed::Failed(message),
                    }
                } else {
                    std::borrow::Cow::Borrowed(&bytes[..])
                };
                let result = match format {
                    Format::Word => office::docx_markdown(&package).map(Parsed::Markdown),
                    Format::Slides => office::pptx_markdown(&package).map(Parsed::Markdown),
                    Format::Epub => office::epub_markdown(&package).map(Parsed::Markdown),
                    _ => match office::workbook_tables(&package) {
                        // An encrypted workbook reads as a compound file
                        // calamine can't open: ask for its password.
                        Err(_) if office::is_compound(&package) && password.is_none() => return Parsed::Locked { wrong: false },
                        other => other.map(Parsed::Sheets),
                    },
                };
                match result {
                    Ok(parsed) => parsed,
                    Err(OfficeError::Password { wrong }) => Parsed::Locked { wrong },
                    Err(OfficeError::Invalid(message)) => Parsed::Failed(message),
                }
            })),
            Format::Zip => {
                if bytes.len() as u64 > archive::MAX_ARCHIVE {
                    self.shown = Shown::Failed(format!(
                        "Archives are browsed up to {}; this one is {}.",
                        crate::format::bytes(archive::MAX_ARCHIVE),
                        crate::format::bytes(bytes.len() as u64)
                    ));
                    None
                } else {
                    Some(Box::new(move || match archive::list(&bytes) {
                        Ok(listing) => Parsed::Archive(listing),
                        Err(message) => Parsed::Failed(message),
                    }))
                }
            }
            Format::Rtf => Some(Box::new(move || match super::rtf::rtf_markdown(&bytes) {
                Ok(markdown) => Parsed::Markdown(markdown),
                Err(message) => Parsed::Failed(message),
            })),
            Format::Font => Some(Box::new(move || match super::font_info(&bytes) {
                Some((family, glyphs)) => Parsed::Font(family, glyphs),
                None => Parsed::Failed("It isn’t a font Orbit can read.".into()),
            })),
            Format::Audio => Some(Box::new(move || match audio::decode(bytes, &extension) {
                Ok(clip) => Parsed::Audio(clip),
                Err(message) => Parsed::Failed(message),
            })),
            Format::Video if !crate::video::available() => {
                self.shown = Shown::Failed("Videos can’t play inside Orbit on this computer. Open it in your video player.".into());
                None
            }
            Format::Video => Some(Box::new(move || match crate::video::write_preview(&bytes, &extension) {
                Ok(path) => Parsed::Video(path),
                Err(message) => Parsed::Failed(message),
            })),
        };
        let Some(parse) = parse else {
            cx.notify();
            return;
        };
        if !format.is_text() {
            self.shown = Shown::Loading;
        }
        let task = cx.background_spawn(async move { parse() });
        cx.spawn_in(window, async move |this, cx| {
            let parsed = task.await;
            let _ = this.update_in(cx, |this, window, cx| this.parsed(parsed, window, cx));
        })
        .detach();
        cx.notify();
    }

    fn parsed(&mut self, parsed: Parsed, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = match parsed {
            Parsed::Markdown(text) => Shown::Markdown(text.into()),
            Parsed::Table(table) => Shown::Table(Arc::new(table)),
            Parsed::Sheets(sheets) => {
                self.sheet = 0;
                Shown::Sheets(sheets)
            }
            Parsed::Notebook(notebook) => {
                let images: Vec<Vec<Option<Arc<Image>>>> = notebook
                    .cells
                    .iter()
                    .map(|cell| match cell {
                        NotebookCell::Code { outputs, .. } => outputs
                            .iter()
                            .map(|o| match o {
                                CellOutput::Image { png, data } => Some(Arc::new(Image::from_bytes(
                                    if *png { ImageFormat::Png } else { ImageFormat::Jpeg },
                                    data.clone(),
                                ))),
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    })
                    .collect();
                let list = ListState::new(notebook.cells.len(), ListAlignment::Top, px(400.));
                Shown::Notebook(Arc::new(notebook), Arc::new(images), list)
            }
            Parsed::Svg(svg) => Shown::Image(Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))),
            Parsed::Pdf(doc) => {
                let list = ListState::new(doc.pages.len(), ListAlignment::Top, px(800.));
                Shown::Pdf(Arc::new(doc), list)
            }
            Parsed::Archive(listing) => Shown::Archive(Arc::new(listing)),
            Parsed::Font(family, glyphs) => {
                if let Some(bytes) = self.bytes.clone()
                    && let Err(e) = cx.text_system().add_fonts(vec![std::borrow::Cow::Owned(bytes.to_vec())])
                {
                    log::warn!("font preview: {e:#}");
                }
                Shown::Font { family: family.into(), glyphs }
            }
            Parsed::Audio(clip) => Shown::Audio(Arc::new(clip)),
            Parsed::Video(path) => {
                let spec = crate::video::VideoSpec::new(path.display().to_string(), self.name.clone());
                Shown::Video(cx.new(|cx| crate::video::VideoPlayer::new(spec, window, cx)))
            }
            Parsed::Locked { wrong } => {
                let input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Password"));
                self._subscriptions.push(cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        let password = input.read(cx).value().to_string();
                        this.unlock(password, window, cx);
                    }
                }));
                let focus = input.clone();
                window.defer(cx, move |window, cx| focus.update(cx, |i, cx| i.focus(window, cx)));
                Shown::Locked { input, wrong }
            }
            Parsed::Failed(message) => {
                if self.format.is_text() {
                    // The source still shows; the rendered view says why not.
                    Shown::Failed(message)
                } else {
                    Shown::Failed(message)
                }
            }
        };
        cx.notify();
    }

    fn unlock(&mut self, password: String, window: &mut Window, cx: &mut Context<Self>) {
        if password.is_empty() {
            return;
        }
        self.password = Some(password);
        self.start(window, cx);
    }

    // ── Toolbar ──────────────────────────────────────────────────────────

    /// What Copy contents copies, when the file has text.
    pub fn copy_text(&self) -> Option<String> {
        match &self.shown {
            Shown::Markdown(text) => Some(text.to_string()),
            Shown::Sheets(sheets) => sheets.get(self.sheet).map(|(_, t)| table::table_text(t)),
            _ if self.format.is_text() && !self.text.is_empty() => Some(self.text.to_string()),
            _ => None,
        }
    }

    pub fn shows_source(&self) -> bool {
        self.format.is_text() && (self.mode == Mode::Source || self.format.rendered_label().is_none())
    }

    pub fn set_wrap(&mut self, wrap: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.wrap = wrap;
        if let Some(source) = &self.source {
            source.update(cx, |s, cx| s.set_soft_wrap(wrap, window, cx));
        }
        cx.notify();
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.zoom = zoom;
        self.stale.extend(self.pages.drain().map(|(_, i)| i));
        self.page_order.clear();
        self.pending.clear();
        if let Shown::Pdf(doc, list) = &self.shown {
            list.reset(doc.pages.len());
        }
        cx.notify();
    }

    /// The controls that apply to this file: rendered/source, wrap, Copy
    /// contents, PDF zoom, and Open in preview for HTML.
    pub fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let mut bar = h_flex().gap_1().flex_none();
        if let (Some(label), false) = (self.format.rendered_label(), self.rendered_only) {
            let selected = if self.mode == Mode::Rendered { 0 } else { 1 };
            let view = view.clone();
            bar = bar.child(
                TabBar::new("preview-mode")
                    .xsmall()
                    .segmented()
                    .child(Tab::new().label(label))
                    .child(Tab::new().label("Source"))
                    .selected_index(selected)
                    .on_click(move |ix, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.mode = if *ix == 0 { Mode::Rendered } else { Mode::Source };
                            cx.notify();
                        });
                    }),
            );
        }
        if self.shows_source() && !self.rendered_only {
            let wrap = self.wrap;
            bar = bar.child(
                Button::new("preview-wrap")
                    .ghost()
                    .xsmall()
                    .icon(Lucide::TextWrap)
                    .selected(wrap)
                    .named_tooltip(if wrap { "Turn off word wrap" } else { "Turn on word wrap" })
                    .on_click(cx.listener(move |this, _, window, cx| this.set_wrap(!wrap, window, cx))),
            );
        }
        if let Shown::Pdf(..) = self.shown {
            let zoom = self.zoom;
            let ix = ZOOMS.iter().position(|z| (*z - zoom).abs() < 0.01).unwrap_or(2);
            bar = bar
                .child(
                    Button::new("pdf-zoom-out")
                        .ghost()
                        .xsmall()
                        .icon(Lucide::ZoomOut)
                        .named_tooltip("Zoom out")
                        .disabled(ix == 0)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_zoom(ZOOMS[ix.saturating_sub(1)], cx))),
                )
                .child(div().w(rems(2.5)).text_xs().text_center().child(format!("{:.0}%", zoom * 100.)))
                .child(
                    Button::new("pdf-zoom-in")
                        .ghost()
                        .xsmall()
                        .icon(Lucide::ZoomIn)
                        .named_tooltip("Zoom in")
                        .disabled(ix + 1 >= ZOOMS.len())
                        .on_click(cx.listener(move |this, _, _, cx| this.set_zoom(ZOOMS[(ix + 1).min(ZOOMS.len() - 1)], cx))),
                );
        }
        if self.browser && self.format == Format::Html {
            bar = bar.child(
                Button::new("preview-browser")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Globe)
                    .named_tooltip("Open in the preview browser")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FilePreviewEvent::OpenInBrowser))),
            );
        }
        // The file viewer copies the text of a file it shows itself.
        if let Some(text) = self.copy_text().filter(|_| !self.rendered_only) {
            bar = bar.child(
                Button::new("preview-copy").ghost().xsmall().icon(IconName::Copy).named_tooltip("Copy contents").on_click(move |_, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    window.push_notification("Copied the contents", cx);
                }),
            );
        }
        bar.into_any_element()
    }

    // ── PDF pages ────────────────────────────────────────────────────────

    fn want_page(&mut self, index: usize, scale: f32, cx: &mut Context<Self>) {
        let Shown::Pdf(doc, _) = &self.shown else { return };
        if self.pages.contains_key(&index) || !self.pending.insert(index) {
            return;
        }
        let rx = doc.render(index, scale);
        let zoom = self.zoom;
        // Waited for off the UI thread: the PDF worker's reply then never
        // wakes a UI task from its own thread (which GPUI's test scheduler
        // rejects as non-deterministic).
        let rendered = cx.background_executor().spawn(async move { futures::executor::block_on(rx).ok().flatten() });
        cx.spawn(async move |this, cx| {
            let page = rendered.await;
            let _ = this.update(cx, |this, cx| {
                this.pending.remove(&index);
                // Drawn at an old zoom: drawn again when next shown.
                if (this.zoom - zoom).abs() > 0.001 {
                    return;
                }
                let Some(page) = page else { return };
                let Some(buffer) = image::RgbaImage::from_raw(page.width, page.height, page.bgra) else { return };
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
                this.pages.insert(index, image);
                this.page_order.push(index);
                while this.page_order.len() > PAGES_KEPT {
                    let old = this.page_order.remove(0);
                    if let Some(image) = this.pages.remove(&old) {
                        this.stale.push(image);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_pdf(&self, doc: Arc<PdfDocument>, list_state: ListState, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let zoom = self.zoom;
        let scale_factor = window.scale_factor();
        let pages: HashMap<usize, Arc<RenderImage>> = self.pages.clone();
        let count = doc.pages.len();
        v_flex()
            .size_full()
            .bg(cx.theme().muted.opacity(0.4))
            .child(
                list(list_state, move |ix, _, cx| {
                    let (w, h) = doc.pages[ix];
                    // Points to pixels at 96 dpi, then zoomed.
                    let (width, height) = (px(w * zoom * 96. / 72.), px(h * zoom * 96. / 72.));
                    let page: AnyElement = match pages.get(&ix) {
                        Some(image) => img(image.clone()).w(width).h(height).into_any_element(),
                        None => {
                            let scale = zoom * 96. / 72. * scale_factor;
                            let _ = view.update(cx, |this, cx| this.want_page(ix, scale, cx));
                            div().w(width).h(height).bg(cx.theme().background).into_any_element()
                        }
                    };
                    v_flex()
                        .w_full()
                        .items_center()
                        .py_2()
                        .gap_1()
                        .child(div().shadow_sm().border_1().border_color(cx.theme().border).child(page))
                        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(format!("{} of {count}", ix + 1)))
                        .into_any_element()
                })
                .flex_1()
                .size_full(),
            )
            .into_any_element()
    }

    // ── Archives ─────────────────────────────────────────────────────────

    fn open_entry(&mut self, entry: ArchiveEntry, password: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes) = self.bytes.clone() else { return };
        self.entry_error = None;
        let index = entry.index;
        let task = cx.background_spawn(async move { archive::read_entry(&bytes, index, password.as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(data) => {
                        this.entry_lock = None;
                        let name = entry.name.rsplit('/').next().unwrap_or(&entry.name).to_owned();
                        let preview = cx.new(|cx| FilePreview::new(name, data, window, cx));
                        this.entry = Some((entry.name.clone(), preview));
                    }
                    Err(EntryError::Password { wrong }) => {
                        let input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Password"));
                        let picked = entry.clone();
                        this._subscriptions.push(cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
                            if let InputEvent::PressEnter { .. } = event {
                                let password = input.read(cx).value().to_string();
                                this.open_entry(picked.clone(), Some(password), window, cx);
                            }
                        }));
                        let focus = input.clone();
                        window.defer(cx, move |window, cx| focus.update(cx, |i, cx| i.focus(window, cx)));
                        this.entry_lock = Some((index, input, wrong));
                    }
                    Err(EntryError::TooLarge) => {
                        this.entry_error = Some(format!(
                            "{} is larger than {}; Orbit previews smaller entries.",
                            entry.name,
                            crate::format::bytes(archive::MAX_ENTRY)
                        ))
                    }
                    Err(EntryError::Invalid(message)) => this.entry_error = Some(format!("Couldn’t read {}: {message}", entry.name)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_archive(&self, listing: Arc<Listing>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        if let Some((name, preview)) = &self.entry {
            let toolbar = preview.update(cx, |p, cx| p.render_toolbar(cx));
            return v_flex()
                .size_full()
                .child(
                    h_flex()
                        .h_8()
                        .flex_none()
                        .px_2()
                        .gap_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            Button::new("archive-back")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ArrowLeft)
                                .label("Archive")
                                .tooltip("Back to the archive’s entries")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.entry = None;
                                    cx.notify();
                                })),
                        )
                        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(name.clone()))
                        .child(toolbar),
                )
                .child(div().flex_1().min_h_0().flex().flex_col().child(preview.clone()))
                .into_any_element();
        }
        let view = cx.entity().downgrade();
        let entries = listing.entries.clone();
        let count = entries.len();
        let summary = format!(
            "{} {} · {} uncompressed{}{}",
            count,
            if count == 1 { "entry" } else { "entries" },
            crate::format::bytes(listing.total_size()),
            if listing.encrypted() { " · encrypted" } else { "" },
            if listing.truncated { " · more not listed" } else { "" },
        );
        let lock = self.entry_lock.clone();
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .h_7()
                    .flex_none()
                    .px_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(summary),
            )
            .when_some(lock, |el, (index, input, wrong)| {
                let name = listing.entries.iter().find(|e| e.index == index).map(|e| e.name.clone()).unwrap_or_default();
                el.child(
                    v_flex()
                        .flex_none()
                        .px_3()
                        .py_2()
                        .gap_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .text_xs()
                        .child(format!("{name} is encrypted. Enter its password and press Enter."))
                        .child(Input::new(&input).xsmall().w(rems(16.)))
                        .when(wrong, |el| el.child(div().text_color(theme.danger).child("That password didn’t open it."))),
                )
            })
            .when_some(self.entry_error.clone(), |el, error| {
                el.child(div().flex_none().px_3().py_1().text_xs().text_color(theme.danger).child(error))
            })
            .child(
                uniform_list("archive-entries", count, move |range, _, cx| {
                    let theme = cx.theme().clone();
                    range
                        .map(|ix| {
                            let entry = entries[ix].clone();
                            let depth = entry.name.trim_end_matches('/').matches('/').count();
                            let label = entry.name.trim_end_matches('/').rsplit('/').next().unwrap_or(&entry.name).to_owned();
                            let open = entry.clone();
                            let view = view.clone();
                            h_flex()
                                .id(SharedString::from(format!("archive-{}", entry.index)))
                                .h_7()
                                .px_2()
                                .pl(rems(0.5 + depth as f32 * 0.875))
                                .gap_1p5()
                                .text_xs()
                                .rounded(theme.radius)
                                .when(!entry.is_dir, |el| {
                                    el.cursor_pointer().hover(|s| s.bg(theme.muted)).on_click(move |_, window, cx| {
                                        let _ = view.update(cx, |this, cx| this.open_entry(open.clone(), None, window, cx));
                                    })
                                })
                                .child(super::super::file_icon(&entry.name, entry.is_dir, true).xsmall().text_color(theme.muted_foreground))
                                .child(div().flex_1().min_w_0().truncate().child(label))
                                .when(entry.encrypted, |el| el.child(Icon::new(Lucide::Lock).xsmall().text_color(theme.muted_foreground)))
                                .when(!entry.is_dir, |el| {
                                    el.child(div().flex_none().text_color(theme.muted_foreground).child(crate::format::bytes(entry.size)))
                                })
                        })
                        .collect()
                })
                .flex_1()
                .p_1(),
            )
            .into_any_element()
    }

    // ── Audio ────────────────────────────────────────────────────────────

    fn toggle_play(&mut self, clip: Arc<Clip>, cx: &mut Context<Self>) {
        if self.player.is_none() {
            match Player::new(clip) {
                Ok(player) => self.player = Some(player),
                Err(message) => {
                    self.player_error = Some(message);
                    cx.notify();
                    return;
                }
            }
        }
        let Some(player) = &self.player else { return };
        let transport = player.transport.clone();
        if transport.frame() + 1 >= player.clip.frames() {
            transport.seek(0);
        }
        transport.set_playing(!transport.is_playing());
        if transport.is_playing() {
            // Move the clock while it plays.
            self.tick = cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                    let Ok(playing) = this.update(cx, |_, cx| {
                        cx.notify();
                        transport.is_playing()
                    }) else {
                        return;
                    };
                    if !playing {
                        return;
                    }
                }
            });
        }
        cx.notify();
    }

    fn seek_by(&mut self, seconds: f64, cx: &mut Context<Self>) {
        let Some(player) = &self.player else { return };
        let rate = f64::from(player.clip.rate);
        let frame = (player.transport.frame() as f64 + seconds * rate).clamp(0.0, player.clip.frames() as f64) as usize;
        player.transport.seek(frame);
        cx.notify();
    }

    fn render_audio(&self, clip: Arc<Clip>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (position, playing) = match &self.player {
            Some(p) => (p.transport.frame() as f64 / f64::from(clip.rate.max(1)), p.transport.is_playing()),
            None => (0.0, false),
        };
        let total = clip.seconds();
        let share = if total > 0.0 { (position / total).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let play_clip = clip.clone();
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_4()
            .p_8()
            .child(Icon::new(Lucide::Music).large().text_color(theme.muted_foreground))
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(self.name.clone()))
            .child(
                h_flex()
                    .w(rems(24.))
                    .gap_2()
                    .child(
                        Button::new("audio-back")
                            .ghost()
                            .small()
                            .icon(Lucide::Rewind)
                            .named_tooltip("Back 10 seconds")
                            .disabled(self.player.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.seek_by(-10.0, cx))),
                    )
                    .child(
                        Button::new("audio-play")
                            .primary()
                            .small()
                            .icon(if playing { Lucide::Pause } else { Lucide::Play })
                            .named_tooltip(if playing { "Pause" } else { "Play" })
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_play(play_clip.clone(), cx))),
                    )
                    .child(
                        Button::new("audio-forward")
                            .ghost()
                            .small()
                            .icon(Lucide::FastForward)
                            .named_tooltip("Forward 10 seconds")
                            .disabled(self.player.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.seek_by(10.0, cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_1p5()
                            .rounded_full()
                            .bg(theme.muted)
                            .child(div().h_full().rounded_full().bg(theme.primary).w(relative(share))),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} / {}", audio::clock(position), audio::clock(total))),
                    ),
            )
            .when(clip.cut, |el| {
                el.child(div().text_xs().text_color(theme.warning).child("Only the beginning plays; open it in your player for the rest."))
            })
            .when_some(self.player_error.clone(), |el, e| el.child(div().text_xs().text_color(theme.danger).child(e)))
            .into_any_element()
    }

    // ── Body ─────────────────────────────────────────────────────────────

    fn render_notebook(&self, notebook: Arc<Notebook>, images: Arc<Vec<Vec<Option<Arc<Image>>>>>, state: ListState) -> AnyElement {
        list(state, move |ix, _, cx| {
            let theme = cx.theme().clone();
            let cell = &notebook.cells[ix];
            let body: AnyElement = match cell {
                NotebookCell::Markdown(text) | NotebookCell::Raw(text) => {
                    TextView::markdown(("nb-md", ix), text.clone()).selectable(true).into_any_element()
                }
                NotebookCell::Code { source, count, outputs } => {
                    let fenced = format!("```{}\n{}\n```", notebook.language, source.trim_end());
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(match count {
                                    Some(n) => format!("In [{n}]"),
                                    None => "In [ ]".to_owned(),
                                }),
                        )
                        .child(TextView::markdown(("nb-code", ix), fenced).selectable(true))
                        .children(outputs.iter().enumerate().map(|(o, output)| match output {
                            CellOutput::Text(text) => div()
                                .px_2()
                                .py_1()
                                .rounded(theme.radius)
                                .bg(theme.muted.opacity(0.5))
                                .font_family(theme.mono_font_family.clone())
                                .text_xs()
                                .child(text.trim_end().to_owned())
                                .into_any_element(),
                            CellOutput::Error(text) => div()
                                .px_2()
                                .py_1()
                                .rounded(theme.radius)
                                .bg(theme.danger.opacity(0.1))
                                .text_color(theme.danger)
                                .font_family(theme.mono_font_family.clone())
                                .text_xs()
                                .child(text.clone())
                                .into_any_element(),
                            CellOutput::Image { .. } => match images.get(ix).and_then(|i| i.get(o)).cloned().flatten() {
                                Some(image) => img(image).max_w_full().into_any_element(),
                                None => div().into_any_element(),
                            },
                        }))
                        .into_any_element()
                }
            };
            div().px_6().py_2().child(body).into_any_element()
        })
        .size_full()
        .into_any_element()
    }

    fn message(text: String, cx: &App) -> AnyElement {
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_2()
            .p_8()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(text)
            .into_any_element()
    }

    fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        if self.shows_source()
            && let Some(source) = &self.source
        {
            return Editor::new(source).readonly(true).bordered(false).h_full().into_any_element();
        }
        match &self.shown {
            Shown::Loading => Self::message("Reading…".into(), cx),
            Shown::Failed(message) => Self::message(message.clone(), cx),
            Shown::Locked { input, wrong } => {
                let what = match self.format {
                    Format::Pdf => "This PDF",
                    Format::Zip => "This archive",
                    _ => "This document",
                };
                let input = input.clone();
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_8()
                    .child(Icon::new(Lucide::Lock).text_color(theme.muted_foreground))
                    .child(div().text_sm().child(format!("{what} is protected with a password.")))
                    .child(
                        h_flex().gap_2().child(Input::new(&input).small().w(rems(16.))).child(
                            Button::new("unlock").primary().small().label("Open").on_click(cx.listener(move |this, _, window, cx| {
                                let password = input.read(cx).value().to_string();
                                this.unlock(password, window, cx);
                            })),
                        ),
                    )
                    .when(*wrong, |el| el.child(div().text_xs().text_color(theme.danger).child("That password didn’t open it.")))
                    .into_any_element()
            }
            Shown::Text => match self.format {
                Format::Markdown => div()
                    .flex_1()
                    .min_h_0()
                    .px_6()
                    .py_4()
                    .child(TextView::markdown("preview-markdown", self.text.clone()).selectable(true).scrollable(true))
                    .into_any_element(),
                Format::Html => div()
                    .flex_1()
                    .min_h_0()
                    .px_6()
                    .py_4()
                    .child(TextView::html("preview-html", self.text.clone()).selectable(true).scrollable(true))
                    .into_any_element(),
                Format::Svg => {
                    let image = Arc::new(Image::from_bytes(ImageFormat::Svg, self.text.as_bytes().to_vec()));
                    picture(image, &theme)
                }
                _ => Self::message("Reading…".into(), cx),
            },
            Shown::Markdown(text) => div()
                .flex_1()
                .min_h_0()
                .px_6()
                .py_4()
                .child(TextView::markdown("preview-document", text.clone()).selectable(true).scrollable(true))
                .into_any_element(),
            Shown::Table(table) => table::render_table("preview-table", table.clone(), cx),
            Shown::Sheets(sheets) => {
                let selected = self.sheet.min(sheets.len().saturating_sub(1));
                let table = sheets[selected].1.clone();
                let names: Vec<String> = sheets.iter().map(|(n, _)| n.clone()).collect();
                let view = cx.entity().downgrade();
                v_flex()
                    .size_full()
                    .child(table::render_table(format!("sheet-{selected}"), table, cx))
                    .when(names.len() > 1, |el| {
                        el.child(
                            h_flex().flex_none().px_2().py_1().border_t_1().border_color(theme.border).child(
                                TabBar::new("sheets")
                                    .xsmall()
                                    .children(names.into_iter().map(|n| Tab::new().label(n)))
                                    .selected_index(selected)
                                    .on_click(move |ix, _, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            this.sheet = *ix;
                                            cx.notify();
                                        });
                                    }),
                            ),
                        )
                    })
                    .into_any_element()
            }
            Shown::Notebook(notebook, images, state) => self.render_notebook(notebook.clone(), images.clone(), state.clone()),
            Shown::Image(image) => picture(image.clone(), &theme),
            Shown::Pdf(doc, state) => {
                let (doc, state) = (doc.clone(), state.clone());
                self.render_pdf(doc, state, window, cx)
            }
            Shown::Archive(listing) => self.render_archive(listing.clone(), cx),
            Shown::Font { family, glyphs } => {
                let family = family.clone();
                v_flex()
                    .id("font-specimen")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_6()
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(family.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{glyphs} glyphs"))),
                    )
                    .children([(rems(2.25), "The quick brown fox jumps over the lazy dog"), (rems(1.25), "ABCDEFGHIJKLMNOPQRSTUVWXYZ"), (rems(1.25), "abcdefghijklmnopqrstuvwxyz"), (rems(1.25), "0123456789 !?&@#%*()[]{}"), (rems(0.875), "Pack my box with five dozen liquor jugs. Sphinx of black quartz, judge my vow.")].into_iter().map(
                        |(size, text)| div().font_family(family.clone()).text_size(size).child(text),
                    ))
                    .into_any_element()
            }
            Shown::Audio(clip) => self.render_audio(clip.clone(), cx),
            Shown::Video(player) => div().size_full().p_4().flex().justify_center().child(player.clone()).into_any_element(),
            Shown::Binary(lines) => {
                let lines = lines.clone();
                let shown = (HEX_BYTES as u64).min(self.bytes.as_ref().map_or(0, |b| b.len() as u64));
                let total = self.bytes.as_ref().map_or(0, |b| b.len() as u64);
                v_flex()
                    .size_full()
                    .child(
                        div()
                            .flex_none()
                            .px_3()
                            .py_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .border_b_1()
                            .border_color(theme.border)
                            .child(if shown < total {
                                format!("Binary file · the first {} of {} as hex", crate::format::bytes(shown), crate::format::bytes(total))
                            } else {
                                format!("Binary file · {} as hex", crate::format::bytes(total))
                            }),
                    )
                    .child(
                        uniform_list("hex-lines", lines.len(), move |range, _, cx| {
                            let theme = cx.theme().clone();
                            range
                                .map(|ix| {
                                    div()
                                        .h(rems(1.25))
                                        .px_3()
                                        .whitespace_nowrap()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_xs()
                                        .child(lines[ix].clone())
                                })
                                .collect()
                        })
                        .track_scroll(&self.hex)
                        .flex_1(),
                    )
                    .into_any_element()
            }
        }
    }
}

/// A picture centred on a muted ground, scrolling when larger.
fn picture(image: Arc<Image>, theme: &gpui_kit::component::Theme) -> AnyElement {
    div()
        .id("preview-picture")
        .flex_1()
        .min_h_0()
        .overflow_scroll()
        .p_4()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.muted.opacity(0.4))
        .child(img(image).max_w_full().max_h_full().object_fit(ObjectFit::Contain))
        .into_any_element()
}

impl Render for FilePreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for image in self.stale.drain(..) {
            let _ = window.drop_image(image);
        }
        let notice = self.not_utf8.then(|| {
            let theme = cx.theme();
            div()
                .flex_none()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.warning.opacity(0.12))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(NOT_UTF8_NOTICE)
        });
        v_flex().size_full().min_h_0().children(notice).child(self.render_body(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::sync::Arc;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, WindowOptions};

    use super::{FilePreview, Mode, Shown};
    use crate::files::preview::Format;

    fn zip(password: Option<&str>) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let mut options = zip::write::SimpleFileOptions::default();
        if let Some(password) = password {
            options = options.with_aes_encryption(zip::AesMode::Aes256, password);
        }
        zip.start_file("notes/readme.md", options).unwrap();
        zip.write_all(b"# From the archive\n").unwrap();
        zip.finish().unwrap().into_inner()
    }

    fn open(cx: &mut TestAppContext, name: &'static str, bytes: Vec<u8>) -> (AnyWindowHandle, Entity<FilePreview>) {
        cx.update(gpui_kit::init);
        let bytes: Arc<[u8]> = bytes.into();
        let (handle, view) = cx.update(|cx| {
            let opened = gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                cx.new(|cx| FilePreview::new(name, bytes.clone(), window, cx))
            })
            .unwrap();
            (opened.0, opened.1)
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        (handle, view)
    }

    #[gpui_kit::test]
    fn an_archive_lists_its_entries_and_opens_one_behind_its_password(cx: &mut TestAppContext) {
        let (handle, view) = open(cx, "bundle.zip", zip(Some("s3cret")));
        let entry = cx.update(|cx| match &view.read(cx).shown {
            Shown::Archive(listing) => listing.entries[0].clone(),
            _ => panic!("the archive is listed"),
        });
        assert!(entry.encrypted);
        let try_open = |cx: &mut TestAppContext, password: Option<&str>| {
            let password = password.map(str::to_owned);
            let entry = entry.clone();
            cx.update_window(handle, |_, window, cx| view.update(cx, |p, cx| p.open_entry(entry, password, window, cx))).unwrap();
            cx.run_until_parked();
        };
        // No password yet: the entry asks for one; a wrong one says so.
        try_open(cx, None);
        assert!(cx.update(|cx| view.read(cx).entry_lock.as_ref().is_some_and(|(_, _, wrong)| !wrong)));
        try_open(cx, Some("nope"));
        assert!(cx.update(|cx| view.read(cx).entry_lock.as_ref().is_some_and(|(_, _, wrong)| *wrong)));
        try_open(cx, Some("s3cret"));
        let inner = cx.update(|cx| view.read(cx).entry.as_ref().map(|(_, p)| p.clone())).expect("the entry opens");
        cx.update(|cx| {
            let inner = inner.read(cx);
            assert_eq!(inner.format, Format::Markdown);
            assert_eq!(inner.copy_text().as_deref(), Some("# From the archive\n"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    }

    #[gpui_kit::test]
    fn rendered_kinds_switch_to_their_source_and_wrap(cx: &mut TestAppContext) {
        let (handle, view) = open(cx, "costs.csv", b"name,cost\nAda,3\n".to_vec());
        cx.update(|cx| {
            let preview = view.read(cx);
            assert!(matches!(preview.shown, Shown::Table(ref t) if t.rows.len() == 1));
            assert!(!preview.shows_source());
        });
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |p, cx| {
                p.mode = Mode::Source;
                p.set_wrap(true, window, cx);
            })
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.update(|cx| {
            let preview = view.read(cx);
            assert!(preview.shows_source() && preview.wrap);
            assert_eq!(preview.copy_text().as_deref(), Some("name,cost\nAda,3\n"));
        });
    }

    #[gpui_kit::test]
    fn semicolon_csv_shows_columns_and_latin1_says_it_is_not_utf8(cx: &mut TestAppContext) {
        let (_, view) = open(cx, "prices.csv", b"Name;Price\nTea;1,50\n".to_vec());
        cx.update(|cx| {
            let preview = view.read(cx);
            assert!(matches!(preview.shown, Shown::Table(ref t) if t.header == ["Name", "Price"] && t.rows == [["Tea", "1,50"]]));
            assert!(!preview.not_utf8);
        });
        // Excel on Western Windows writes "Café" as 43 61 66 E9.
        let (handle, view) = open(cx, "export.csv", b"Name,Place\nAnna,Caf\xE9\n".to_vec());
        cx.update(|cx| {
            let preview = view.read(cx);
            assert!(preview.not_utf8);
            assert!(matches!(preview.shown, Shown::Table(ref t) if t.rows == [["Anna", "Caf\u{FFFD}"]]));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    }

    #[gpui_kit::test]
    fn rtf_documents_read_as_text(cx: &mut TestAppContext) {
        let (handle, view) = open(cx, "letter.rtf", br"{\rtf1\ansi{\fonttbl\f0 Helvetica;}\f0 Dear {\b Ada}\par\uc11\u945abcdefghijk!}".to_vec());
        cx.update(|cx| {
            let preview = view.read(cx);
            assert_eq!(preview.format, Format::Rtf);
            assert_eq!(preview.copy_text().as_deref(), Some("Dear **Ada**\n\nα!"));
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    }

    #[gpui_kit::test]
    fn pdf_and_binary_files_show_pages_and_hex(cx: &mut TestAppContext) {
        let (_, pdf) = open(cx, "report.pdf", crate::files::preview::pdf::tests::one_page());
        cx.update(|cx| assert!(matches!(pdf.read(cx).shown, Shown::Pdf(ref doc, _) if doc.pages.len() == 1)));
        // The worker draws pages on its own thread (unit-tested in `pdf`).
        let (_, binary) = open(cx, "blob.bin", vec![0, 1, 2, 3, 255]);
        cx.update(|cx| assert!(matches!(binary.read(cx).shown, Shown::Binary(ref lines) if lines.len() == 1)));
    }
}
