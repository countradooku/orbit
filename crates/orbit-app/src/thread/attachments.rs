//! What you sent with a message, under its bubble.
//!
//! * Images are thumbnails; a click opens them in a viewer that zooms.
//! * Files are chips with their name and size; a click opens the file
//!   preview (highlighted code, rendered documents, PDFs, archives, audio
//!   and more; see `files::preview`) with Save as….
//! * Context (another thread, terminal output, a review comment, a long
//!   paste) is a chip that says what it is, like the composer's, and opens
//!   the same preview. A pull request or issue chip names it (`#12 Fix the
//!   login redirect`) and opens it in the browser while the thread still
//!   links it.
//!
//! Blobs are read from the host once per thread view and kept by hash.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;
use crate::composer::ContextKind;
use crate::format;
use crate::ui::NamedTooltip as _;

/// Previews read past this many bytes are cut (Save as… writes all of it).
const PREVIEW_BYTES: usize = 256 * 1024;

/// A blob read from the host.
#[derive(Clone)]
pub(crate) enum Blob {
    Loading,
    Image(Arc<Image>),
    Text(SharedString),
    Failed(SharedString),
}

fn image_format(mime: &str) -> Option<ImageFormat> {
    Some(match mime.split(';').next().unwrap_or_default().trim() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        "image/svg+xml" => ImageFormat::Svg,
        _ => return None,
    })
}

pub(crate) fn is_image(a: &Attachment) -> bool {
    image_format(&a.mime).is_some()
}

/// The attachments of a message, split: context chips, images, other files.
pub(crate) fn split(attachments: &[Attachment]) -> (Vec<(&Attachment, ContextKind)>, Vec<&Attachment>, Vec<&Attachment>) {
    let mut context = Vec::new();
    let mut images = Vec::new();
    let mut files = Vec::new();
    for a in attachments {
        match crate::composer::context_kind(&a.mime) {
            Some(kind) => context.push((a, kind)),
            None if is_image(a) => images.push(a),
            None => files.push(a),
        }
    }
    (context, images, files)
}

/// A context chip's name without the extension Orbit gave its file.
fn context_name(a: &Attachment) -> String {
    a.name.strip_suffix(".md").or_else(|| a.name.strip_suffix(".txt")).unwrap_or(&a.name).replace('-', " ")
}

/// A pull request or issue chip's key (`#12`, `ENG-42`): its name's first
/// word, as the composer named it.
fn link_key(a: &Attachment) -> &str {
    a.name.split_whitespace().next().unwrap_or_default()
}

/// What a context chip says: a thread's or link's name, else its kind.
fn context_label(a: &Attachment, kind: ContextKind) -> String {
    match kind {
        ContextKind::Thread => context_name(a),
        ContextKind::PullRequest | ContextKind::Issue if !a.name.trim().is_empty() => a.name.clone(),
        // The selector, as named when it was picked.
        ContextKind::Element => crate::composer::context_title(&a.name, kind).to_owned(),
        // A quote by its first words, a machine by its name.
        ContextKind::Citation | ContextKind::Machine if !a.name.trim().is_empty() => a.name.clone(),
        _ => kind.label().to_owned(),
    }
}

fn context_icon(kind: ContextKind) -> Icon {
    match kind {
        ContextKind::Thread => Icon::new(Lucide::MessagesSquare),
        ContextKind::Terminal => Icon::new(Lucide::SquareTerminal),
        ContextKind::Comment => Icon::new(Lucide::MessageSquareText),
        ContextKind::Paste => Icon::new(Lucide::ClipboardPaste),
        ContextKind::PullRequest => Icon::new(Lucide::GitPullRequest),
        ContextKind::Issue => Icon::new(Lucide::CircleDot),
        ContextKind::Element => Icon::new(Lucide::SquareDashedMousePointer),
        ContextKind::Citation => Icon::new(Lucide::TextQuote),
        ContextKind::Machine => Icon::new(Lucide::Server),
    }
}

impl ThreadView {
    /// Starts reading `attachment` from the host, once.
    pub(crate) fn read_blob(&mut self, attachment: &Attachment, cx: &mut Context<Self>) {
        if self.blobs.contains_key(&attachment.hash) {
            return;
        }
        self.blobs.insert(attachment.hash.clone(), Blob::Loading);
        let (hash, mime) = (attachment.hash.clone(), attachment.mime.clone());
        let task = self.app.update(cx, |app, cx| app.call(Command::ReadBlob { hash: hash.clone() }, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let blob = match (result, image_format(&mime)) {
                    (Ok(Reply::Bytes(bytes)), Some(format)) => Blob::Image(Arc::new(Image::from_bytes(format, bytes))),
                    (Ok(Reply::Bytes(bytes)), None) => {
                        let shown = &bytes[..bytes.len().min(PREVIEW_BYTES)];
                        let mut text = String::from_utf8_lossy(shown).into_owned();
                        if bytes.len() > PREVIEW_BYTES {
                            text.push_str("\n…");
                        }
                        Blob::Text(text.into())
                    }
                    (Ok(_), _) => Blob::Failed("The host sent something unexpected.".into()),
                    (Err(message), _) => Blob::Failed(message.into()),
                };
                this.blobs.insert(hash, blob);
                // A thumbnail changes its message's height.
                this.scroller.update(cx, |s, cx| s.remeasure(cx));
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the image attachments of your messages, for their thumbnails.
    pub(crate) fn read_thumbnails(&mut self, messages: &[Attachment], cx: &mut Context<Self>) {
        for a in messages.iter().filter(|a| is_image(a) && crate::composer::context_kind(&a.mime).is_none()) {
            self.read_blob(a, cx);
        }
    }

    /// Opens an attachment: images in the viewer, anything else as a
    /// preview, both with Save as….
    pub(crate) fn open_attachment(&mut self, attachment: Attachment, window: &mut Window, cx: &mut Context<Self>) {
        if !is_image(&attachment) {
            let title: SharedString = match crate::composer::context_kind(&attachment.mime) {
                Some(kind) => format!("{} · {}", kind.label(), context_name(&attachment)).into(),
                None => attachment.name.clone().into(),
            };
            crate::files::preview::dialog::open(&self.app, attachment, title, window, cx);
            return;
        }
        self.read_blob(&attachment, cx);
        let view = cx.weak_entity();
        let zoom = Rc::new(Cell::new(0.0_f32));
        let app = self.app.clone();
        let context = crate::composer::context_kind(&attachment.mime);
        let title: SharedString = match context {
            Some(kind) => format!("{} · {}", kind.label(), context_name(&attachment)).into(),
            None => attachment.name.clone().into(),
        };
        crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
            let theme = cx.theme().clone();
            let blob = view.upgrade().and_then(|v| v.read(cx).blobs.get(&attachment.hash).cloned()).unwrap_or(Blob::Loading);
            let image = matches!(blob, Blob::Image(_));
            let body: AnyElement = match blob {
                Blob::Loading => h_flex().h(rems(8.)).justify_center().child(Spinner::new().small()).into_any_element(),
                Blob::Failed(message) => {
                    div().text_sm().text_color(theme.danger).child(format!("Couldn’t read it: {message}")).into_any_element()
                }
                Blob::Image(image) => viewer(image, zoom.clone(), &theme),
                Blob::Text(text) if context.is_some() || attachment.name.ends_with(".md") => div()
                    .id("attachment-text")
                    .max_h(rems(32.))
                    .overflow_y_scroll()
                    .text_sm()
                    .child(TextView::markdown("attachment-markdown", text).selectable(true))
                    .into_any_element(),
                Blob::Text(text) => div()
                    .id("attachment-text")
                    .max_h(rems(32.))
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .child(text)
                    .into_any_element(),
            };
            let save = attachment.clone();
            let app = app.clone();
            let zoom_out = zoom.clone();
            let zoom_in = zoom.clone();
            dialog
                .title(title.clone())
                .w(if image { px(840.) } else { px(660.) })
                .child(body)
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{} · {}", save.mime.split(';').next().unwrap_or(""), format::bytes(save.size))))
                        .child(div().flex_1())
                        .when(image, |el| {
                            el.child(
                                Button::new("zoom-out")
                                    .ghost()
                                    .small()
                                    .icon(Lucide::ZoomOut)
                                    .named_tooltip("Zoom out")
                                    .disabled(zoom.get() <= 0.0)
                                    .on_click(move |_, window, _| {
                                        zoom_out.set(step_zoom(zoom_out.get(), false));
                                        window.refresh();
                                    }),
                            )
                            .child(div().w(rems(3.)).text_xs().text_center().text_color(theme.muted_foreground).child(zoom_label(zoom.get())))
                            .child(
                                Button::new("zoom-in")
                                    .ghost()
                                    .small()
                                    .icon(Lucide::ZoomIn)
                                    .named_tooltip("Zoom in")
                                    .disabled(zoom.get() >= ZOOMS[ZOOMS.len() - 1])
                                    .on_click(move |_, window, _| {
                                        zoom_in.set(step_zoom(zoom_in.get(), true));
                                        window.refresh();
                                    }),
                            )
                        })
                        .child(
                            Button::new("save-attachment").outline().small().icon(IconName::ArrowDown).label("Save as…").on_click(
                                move |_, window, cx| save_as(&app, save.clone(), window, cx),
                            ),
                        ),
                )
        });
    }
}

/// Zoom steps as a share of the dialog's width; 0 fits the picture.
const ZOOMS: [f32; 5] = [0.0, 1.0, 1.5, 2.0, 3.0];

pub(super) fn step_zoom(current: f32, up: bool) -> f32 {
    let ix = ZOOMS.iter().position(|z| (*z - current).abs() < 0.01).unwrap_or(0);
    let next = if up { (ix + 1).min(ZOOMS.len() - 1) } else { ix.saturating_sub(1) };
    ZOOMS[next]
}

pub(super) fn zoom_label(zoom: f32) -> String {
    if zoom == 0.0 { "Fit".to_owned() } else { format!("{:.0}%", zoom * 100.0) }
}

/// The picture, fitted or zoomed, in a frame that scrolls both ways.
pub(super) fn viewer(image: Arc<Image>, zoom: Rc<Cell<f32>>, theme: &gpui_kit::component::Theme) -> AnyElement {
    viewer_from(ImageSource::from(image), zoom, theme)
}

/// The viewer's frame for any picture (a file, an address, a diagram).
pub(super) fn viewer_from(image: ImageSource, zoom: Rc<Cell<f32>>, theme: &gpui_kit::component::Theme) -> AnyElement {
    let z = zoom.get();
    div()
        .id("attachment-viewer")
        .h(rems(36.))
        .w_full()
        .overflow_scroll()
        .rounded(theme.radius)
        .bg(theme.muted)
        .child(if z == 0.0 {
            div().size_full().flex().items_center().justify_center().child(img(image).max_w_full().max_h_full().object_fit(ObjectFit::Contain))
        } else {
            div().w(relative(z)).child(img(image).w_full().object_fit(ObjectFit::Contain))
        })
        .into_any_element()
}

/// Asks where to save the attachment, then writes it there.
pub(crate) fn save_as(app: &Entity<crate::app_state::AppState>, attachment: Attachment, window: &mut Window, cx: &mut App) {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(std::path::PathBuf::from);
    let dir = home.map(|h| h.join("Downloads")).filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir);
    let picked = cx.prompt_for_new_path(&dir, Some(&attachment.name));
    let read = app.update(cx, |app, cx| app.call(Command::ReadBlob { hash: attachment.hash.clone() }, cx));
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(path))) = picked.await else { return };
            let result = match read.await {
                Ok(Reply::Bytes(bytes)) => std::fs::write(&path, bytes).map_err(|e| e.to_string()),
                Ok(_) => Err("The host sent something unexpected.".to_owned()),
                Err(message) => Err(message),
            };
            let _ = cx.update(|window, cx| match result {
                Ok(()) => window.push_notification(format!("Saved {}", path.display()), cx),
                Err(message) => window.push_notification(
                    gpui_kit::component::notification::Notification::error(message).title("Couldn’t save it"),
                    cx,
                ),
            });
        })
        .detach();
}

/// Thumbnails, file chips and context chips under a sent message.
pub(crate) fn render(this: &ThreadView, weak: &WeakEntity<ThreadView>, item: ItemId, attachments: &[Attachment], theme: &gpui_kit::component::Theme) -> Option<AnyElement> {
    if attachments.is_empty() {
        return None;
    }
    let (context, images, files) = split(attachments);
    let open = |a: &Attachment| {
        let (weak, a) = (weak.clone(), a.clone());
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.open_attachment(a.clone(), window, cx));
        }
    };
    let chip = |id: SharedString, icon: Icon, label: String, detail: Option<String>, tooltip: SharedString| {
        h_flex()
            .id(id)
            .gap_1()
            .h_6()
            .px_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_xs()
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx))
            .child(icon.xsmall())
            .child(div().max_w(rems(14.)).truncate().child(label))
            .when_some(detail, |el, d| el.child(d))
    };
    let mut row = h_flex().gap_1().flex_wrap().justify_end().max_w(relative(0.85));
    for a in images.iter().copied() {
        let thumb: AnyElement = match this.blobs.get(&a.hash) {
            Some(Blob::Image(image)) => img(image.clone()).size_full().object_fit(ObjectFit::Cover).into_any_element(),
            Some(Blob::Failed(_)) => Icon::new(Lucide::ImageOff).small().text_color(theme.muted_foreground).into_any_element(),
            _ => Icon::new(Lucide::Image).small().text_color(theme.muted_foreground).into_any_element(),
        };
        let name: SharedString = a.name.clone().into();
        row = row.child(
            div()
                .id(SharedString::from(format!("thumb-{}-{}", item.0, a.hash)))
                .size(rems(4.))
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .cursor_pointer()
                .hover(|s| s.border_color(theme.ring))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx))
                .on_click({
                    // The message's pictures in the viewer, to step through;
                    // until they are read, the one picture's dialog.
                    let (weak, all, a) = (weak.clone(), images.iter().map(|i| (*i).clone()).collect::<Vec<_>>(), a.clone());
                    move |_, window, cx| {
                        let Some(view) = weak.upgrade() else { return };
                        let loaded: Vec<(String, super::media::Media)> = all
                            .iter()
                            .filter_map(|i| match view.read(cx).blobs.get(&i.hash) {
                                Some(Blob::Image(image)) => Some((i.hash.clone(), super::media::Media::image(i.name.clone(), super::media::Source::Image(image.clone())))),
                                _ => None,
                            })
                            .collect();
                        match loaded.iter().position(|(h, _)| *h == a.hash) {
                            Some(index) => super::media::open(loaded.into_iter().map(|(_, m)| m).collect(), index, window, cx),
                            None => view.update(cx, |this, cx| this.open_attachment(a.clone(), window, cx)),
                        }
                    }
                })
                .child(thumb),
        );
    }
    for a in files {
        row = row.child(
            chip(
                format!("file-{}-{}", item.0, a.hash).into(),
                Icon::new(Lucide::Paperclip),
                a.name.clone(),
                Some(format::bytes(a.size)),
                format!("Open {}", a.name).into(),
            )
            .on_click(open(a)),
        );
    }
    for (a, kind) in context {
        let link = matches!(kind, ContextKind::PullRequest | ContextKind::Issue);
        let tooltip: SharedString = if link { format!("{} {}", kind.label(), a.name).into() } else { kind.tooltip().into() };
        let chip = chip(format!("context-{}-{}", item.0, a.hash).into(), context_icon(kind), context_label(a, kind), None, tooltip);
        row = row.child(if link {
            // The thread's link, when it still has it; else what was sent.
            let (weak, a) = (weak.clone(), a.clone());
            chip.on_click(move |_, window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    let url = this.thread(cx).and_then(|t| t.links.iter().find(|l| l.key == link_key(&a)).map(|l| l.url.clone()));
                    match url {
                        Some(url) => cx.open_url(&url),
                        None => this.open_attachment(a.clone(), window, cx),
                    }
                });
            })
        } else {
            chip.on_click(open(a))
        });
    }
    Some(row.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::{ContextKind, context_label, context_name, link_key, split, step_zoom, zoom_label};
    use orbit_proto::*;

    fn attachment(name: &str, mime: &str) -> Attachment {
        Attachment { name: name.into(), mime: mime.into(), hash: name.into(), size: 1 }
    }

    #[test]
    fn context_is_told_apart_from_files_and_images() {
        let all = vec![
            attachment("shot.png", "image/png"),
            attachment("terminal-selection.md", "text/markdown; orbit-context=terminal"),
            attachment("notes.txt", "text/plain"),
            attachment("fix-the-login.md", "text/markdown; orbit-context=thread"),
            attachment("#add.md", "text/markdown; orbit-context=element"),
            attachment("#add.png", "image/png"),
        ];
        let (context, images, files) = split(&all);
        assert_eq!(images.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["shot.png", "#add.png"]);
        assert_eq!(files.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["notes.txt"]);
        assert_eq!(
            context.iter().map(|(_, k)| *k).collect::<Vec<_>>(),
            [ContextKind::Terminal, ContextKind::Thread, ContextKind::Element]
        );
        assert_eq!(context_name(context[1].0), "fix the login");
    }

    #[test]
    fn pull_request_and_issue_chips_name_what_was_sent() {
        let pr = attachment("#12 Fix the log-in redirect", "text/markdown; orbit-context=pr");
        let (context, _, _) = split(std::slice::from_ref(&pr));
        assert_eq!(context[0].1, ContextKind::PullRequest);
        assert_eq!(context_label(&pr, ContextKind::PullRequest), "#12 Fix the log-in redirect", "titles keep their hyphens");
        assert_eq!(link_key(&pr), "#12");
        let issue = attachment("ENG-42 Crash on start", "text/markdown; orbit-context=issue");
        assert_eq!(link_key(&issue), "ENG-42");
        assert_eq!(context_label(&attachment("", "text/markdown; orbit-context=issue"), ContextKind::Issue), "Issue");
        assert_eq!(context_label(&attachment("x.md", "text/markdown; orbit-context=terminal"), ContextKind::Terminal), "Terminal selection");
    }

    #[test]
    fn zoom_steps_between_fit_and_three_times() {
        assert_eq!(step_zoom(0.0, true), 1.0);
        assert_eq!(step_zoom(3.0, true), 3.0);
        assert_eq!(step_zoom(1.0, false), 0.0);
        assert_eq!(zoom_label(0.0), "Fit");
        assert_eq!(zoom_label(1.5), "150%");
    }
}
