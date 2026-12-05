//! Media in replies and the viewer that opens it.
//!
//! * Images (`![alt](src)`, `<img>`) show in the reply; a click opens the
//!   viewer on it with the reply's other images, to step through.
//! * Audio is a player chip on the line ([`super::audio`]).
//! * Video plays on its line ([`crate::video`]: the system decodes, Orbit
//!   draws), and in the viewer. Where the system can't (Linux without
//!   GStreamer) it is a card that opens the viewer, which hands it to the
//!   system's player.
//!
//! The viewer zooms (fit to 300%), steps with Previous and Next (or the
//! arrow keys), copies the file's path or the image's address, and saves
//! the picture.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_markdown::paths::{MediaKind, media_kind};

use super::markdown::Reply;
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

/// Where a picture comes from.
#[derive(Clone)]
pub(crate) enum Source {
    /// Drawn here (a diagram) or read from the host (an attachment).
    Image(Arc<Image>),
    /// A web or data address.
    Uri(SharedString),
    /// A file on this computer.
    Path(PathBuf),
}

impl Source {
    /// What a video plays from: a web address or a file.
    fn video_address(&self) -> Option<String> {
        match self {
            Source::Uri(uri) if uri.starts_with("http://") || uri.starts_with("https://") => Some(uri.to_string()),
            Source::Path(path) => Some(path.display().to_string()),
            _ => None,
        }
    }

    fn image(&self) -> ImageSource {
        match self {
            Source::Image(image) => ImageSource::from(image.clone()),
            Source::Uri(uri) => ImageSource::from(SharedUri::from(uri.clone())),
            Source::Path(path) => ImageSource::from(path.clone()),
        }
    }

    /// Whether Save as can write the picture: its bytes are here (drawn,
    /// an attachment, a data address, a file), not only on the web.
    fn saveable(&self) -> bool {
        !matches!(self, Source::Uri(uri) if !uri.starts_with("data:"))
    }

    /// What "Copy path" copies: the file's path or the address.
    fn location(&self) -> Option<String> {
        match self {
            Source::Image(_) => None,
            Source::Uri(uri) if uri.starts_with("data:") => None,
            Source::Uri(uri) => Some(uri.to_string()),
            Source::Path(path) => Some(path.display().to_string()),
        }
    }
}

/// One picture or video in the viewer.
#[derive(Clone)]
pub(crate) struct Media {
    name: SharedString,
    kind: MediaKind,
    source: Source,
}

impl Media {
    pub fn image(name: impl Into<SharedString>, source: Source) -> Self {
        Self { name: name.into(), kind: MediaKind::Image, source }
    }
}

/// Where a reply's media `src` points: a web or data address, or a file
/// (relative to the thread's folder).
fn resolve(src: &str, root: Option<&std::path::Path>) -> Source {
    let lower = src.to_ascii_lowercase();
    if ["http://", "https://", "data:"].iter().any(|p| lower.starts_with(p)) {
        return Source::Uri(src.to_owned().into());
    }
    let path = src.strip_prefix("file://").unwrap_or(src);
    let path = PathBuf::from(path);
    match root {
        Some(root) if path.is_relative() => Source::Path(root.join(path)),
        _ => Source::Path(path),
    }
}

/// The name a media file goes by: its alt text, else its file name.
fn media_name(src: &str, alt: &str) -> String {
    if !alt.trim().is_empty() {
        return alt.trim().to_owned();
    }
    let path = src.split(['?', '#']).next().unwrap_or(src);
    orbit_markdown::paths::basename(path).to_owned()
}

/// The images and videos of a reply's prepared source, in order.
pub(crate) fn reply_media(source: &str, root: Option<&std::path::Path>) -> Vec<(String, Media)> {
    let mut out = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find("![") {
        let after = &rest[at + 2..];
        let Some(close) = after.find("](") else { break };
        let alt = &after[..close];
        let dest = &after[close + 2..];
        let Some(end) = dest.find(')') else { break };
        let raw = dest[..end].trim();
        let url = raw.strip_prefix('<').and_then(|r| r.split('>').next()).unwrap_or_else(|| raw.split_whitespace().next().unwrap_or(""));
        let kind = media_kind(url).unwrap_or(MediaKind::Image);
        if kind != MediaKind::Audio && !url.is_empty() {
            out.push((url.to_owned(), Media { name: media_name(url, alt).into(), kind, source: resolve(url, root) }));
        }
        rest = &dest[end..];
    }
    out
}

/// The widest a reply's picture or video is drawn.
const MEDIA_WIDTH: f32 = 36.;
/// A video on a line of text: the line measures it at its natural size, so
/// it gets one.
const INLINE_VIDEO_WIDTH: f32 = 24.;

/// An image, audio or video in a reply, on a line of text.
pub(crate) fn reply_image(reply: &Reply, id: &str, src: &str, alt: &str, window: &mut Window, cx: &mut App) -> AnyElement {
    reply_media_element(reply, id, src, alt, false, window, cx)
}

/// An image, audio or video on its own line of a reply: a video takes the
/// reply's width, up to the widest a picture is drawn.
pub(crate) fn reply_media_block(reply: &Reply, id: &str, src: &str, alt: &str, window: &mut Window, cx: &mut App) -> AnyElement {
    reply_media_element(reply, id, src, alt, true, window, cx)
}

/// A media failure or stand-in, shaped like the reply's audio chip: an icon,
/// the name, and what happened to it.
fn media_chip(icon: Lucide, name: &str, note: Option<&'static str>, theme: &gpui_kit::component::Theme) -> Div {
    h_flex()
        .gap_1p5()
        .h_7()
        .px_2()
        .bg(theme.muted)
        .text_sm()
        .child(Icon::new(icon).xsmall().text_color(theme.muted_foreground))
        .child(div().min_w_0().max_w(rems(22.)).truncate().child(name.to_owned()))
        .when_some(note, |el, note| el.child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(note)))
}

fn reply_media_element(reply: &Reply, id: &str, src: &str, alt: &str, block: bool, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let root = reply.weak.upgrade().and_then(|v| v.read(cx).root.clone());
    let kind = media_kind(src).unwrap_or(MediaKind::Image);
    let name = media_name(src, alt);
    if kind == MediaKind::Audio {
        return super::audio::player(id, &name, resolve(src, root.as_deref()), window, cx);
    }
    let (weak, item, url) = (reply.weak.clone(), reply.item, src.to_owned());
    let open = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
        let Some(view) = weak.upgrade() else { return };
        let (source, root) = {
            let this = view.read(cx);
            let source = this.markdown.get(&item).map(|md| md.read(cx).rendered_text().source().to_owned()).unwrap_or_default();
            (source, this.root.clone())
        };
        let all = reply_media(&source, root.as_deref());
        let index = all.iter().position(|(u, _)| *u == url).unwrap_or(0);
        let items: Vec<Media> = all.into_iter().map(|(_, m)| m).collect();
        if !items.is_empty() {
            open(items, index, window, cx);
        }
    };
    if kind == MediaKind::Video
        && crate::video::available()
        && let Some(address) = resolve(src, root.as_deref()).video_address()
    {
        let spec = crate::video::VideoSpec::new(address, name);
        let video = crate::video::InlineVideo::new(ElementId::Name(format!("{id}-video").into()), spec);
        return div().when(block, |el| el.w_full().max_w(rems(MEDIA_WIDTH))).when(!block, |el| el.w(rems(INLINE_VIDEO_WIDTH))).child(video).into_any_element();
    }
    // A bordered frame that opens the viewer, shared by pictures and the
    // stand-in for a video Orbit can't play itself.
    let frame = div()
        .id(ElementId::Name(id.to_owned().into()))
        .max_w_full()
        .overflow_hidden()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .cursor_pointer()
        .hover(|s| s.border_color(theme.ring))
        .on_click(open);
    if kind == MediaKind::Video {
        return frame.child(media_chip(Lucide::Video, &name, None, &theme)).into_any_element();
    }
    let source = resolve(src, root.as_deref());
    let tip: SharedString = name.clone().into();
    frame
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(
            img(source.image())
                .max_w(rems(MEDIA_WIDTH))
                .max_h(rems(24.))
                .object_fit(ObjectFit::Contain)
                .with_fallback({
                    let theme = theme.clone();
                    move || media_chip(Lucide::ImageOff, &name, Some("Couldn’t load"), &theme).into_any_element()
                }),
        )
        .into_any_element()
}

/// Opens the viewer on `items[index]`.
pub(crate) fn open(items: Vec<Media>, index: usize, window: &mut Window, cx: &mut App) {
    if items.is_empty() {
        return;
    }
    let items = Rc::new(items);
    let at = Rc::new(Cell::new(index.min(items.len() - 1)));
    let zoom = Rc::new(Cell::new(0.0_f32));
    let focus = cx.focus_handle();
    let first = Rc::new(Cell::new(true));
    crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
        if first.replace(false) {
            focus.focus(window, cx);
        }
        let theme = cx.theme().clone();
        let ix = at.get().min(items.len() - 1);
        let media = items[ix].clone();
        let image = media.kind == MediaKind::Image;
        // A web picture has no bytes here to save: Copy link is its way out.
        let saveable = image && media.source.saveable();
        let many = items.len() > 1;
        let step = {
            let (at, zoom, n) = (at.clone(), zoom.clone(), items.len());
            move |forward: bool, window: &mut Window| {
                let i = at.get();
                at.set(if forward { (i + 1) % n } else { (i + n - 1) % n });
                zoom.set(0.0);
                window.refresh();
            }
        };
        let inline = (media.kind == MediaKind::Video && crate::video::available()).then(|| media.source.video_address()).flatten();
        let body: AnyElement = match media.kind {
            MediaKind::Video if let Some(address) = inline => {
                let spec = crate::video::VideoSpec::new(address, media.name.to_string());
                div().w_full().flex().justify_center().child(crate::video::InlineVideo::new(ElementId::Name(format!("media-viewer-video-{ix}").into()), spec)).into_any_element()
            }
            MediaKind::Video => {
                let location = media.source.location();
                v_flex()
                    .h(rems(20.))
                    .w_full()
                    .gap_3()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .child(Icon::new(Lucide::Video).large().text_color(theme.muted_foreground))
                    .child(div().text_sm().child(media.name.clone()))
                    .child(div().text_xs().text_color(theme.muted_foreground).child("Videos play in your system’s player."))
                    .when_some(location, |el, location| {
                        el.child(Button::new("media-play").outline().small().icon(Lucide::Play).label("Open in player").on_click(move |_, _, cx| {
                            let url = if location.contains("://") { location.clone() } else { format!("file://{location}") };
                            cx.open_url(&url);
                        }))
                    })
                    .into_any_element()
            }
            _ => super::attachments::viewer_from(media.source.image(), zoom.clone(), &theme),
        };
        let (prev, next) = (step.clone(), step.clone());
        let (zoom_out, zoom_in) = (zoom.clone(), zoom.clone());
        let location = media.source.location();
        let save = media.source.clone();
        let save_name = media.name.clone();
        dialog
            .title(media.name.clone())
            .w(window.rem_size() * 52.5)
            .child(
                div()
                    .track_focus(&focus)
                    .on_key_down({
                        let step = step.clone();
                        move |event: &KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                            "left" => {
                                step(false, window);
                                cx.stop_propagation();
                            }
                            "right" => {
                                step(true, window);
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    })
                    .child(body),
            )
            .footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .when(many, |el| {
                        el.child(Button::new("media-prev").ghost().small().icon(Lucide::ChevronLeft).named_tooltip("Previous (←)").on_click(move |_, window, _| prev(false, window)))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{} of {}", ix + 1, items.len())))
                            .child(Button::new("media-next").ghost().small().icon(Lucide::ChevronRight).named_tooltip("Next (→)").on_click(move |_, window, _| next(true, window)))
                    })
                    .child(div().flex_1())
                    .when(image, |el| {
                        el.child(
                            Button::new("media-zoom-out")
                                .ghost()
                                .small()
                                .icon(Lucide::ZoomOut)
                                .named_tooltip("Zoom out")
                                .disabled(zoom.get() <= 0.0)
                                .on_click(move |_, window, _| {
                                    zoom_out.set(super::attachments::step_zoom(zoom_out.get(), false));
                                    window.refresh();
                                }),
                        )
                        .child(div().w(rems(3.)).text_xs().text_center().text_color(theme.muted_foreground).child(super::attachments::zoom_label(zoom.get())))
                        .child(
                            Button::new("media-zoom-in")
                                .ghost()
                                .small()
                                .icon(Lucide::ZoomIn)
                                .named_tooltip("Zoom in")
                                .on_click(move |_, window, _| {
                                    zoom_in.set(super::attachments::step_zoom(zoom_in.get(), true));
                                    window.refresh();
                                }),
                        )
                    })
                    .when_some(location, |el, location| {
                        let label = if location.contains("://") { "Copy link" } else { "Copy path" };
                        el.child(Button::new("media-copy-path").ghost().small().icon(Lucide::Copy).label(label).on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(location.clone()));
                            window.push_notification("Copied", cx);
                        }))
                    })
                    .when(saveable, |el| {
                        el.child(Button::new("media-save").outline().small().icon(IconName::ArrowDown).label("Save as…").on_click(move |_, window, cx| {
                            save_as(save.clone(), save_name.to_string(), window, cx)
                        }))
                    }),
            )
    });
}

/// The file name a picture saves under by default.
fn save_name(name: &str, source: &Source) -> String {
    let ext = match source {
        Source::Image(image) => match image.format() {
            ImageFormat::Svg => "svg",
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Gif => "gif",
            ImageFormat::Webp => "webp",
            _ => "img",
        },
        Source::Path(p) => p.extension().and_then(|e| e.to_str()).unwrap_or("png"),
        Source::Uri(u) => u.split(['?', '#']).next().and_then(|p| p.rsplit_once('.')).map(|(_, e)| e).filter(|e| e.len() <= 4).unwrap_or("png"),
    };
    let stem: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') { c } else { '-' }).collect();
    let stem = stem.trim();
    let stem = if stem.is_empty() { "image" } else { stem };
    if stem.to_ascii_lowercase().ends_with(&format!(".{ext}")) { stem.to_owned() } else { format!("{stem}.{ext}") }
}

/// Asks where to save the picture, then writes it there.
fn save_as(source: Source, name: String, window: &mut Window, cx: &mut App) {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let dir = home.map(|h| h.join("Downloads")).filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir);
    let file = save_name(&name, &source);
    let picked = cx.prompt_for_new_path(&dir, Some(&file));
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(path))) = picked.await else { return };
            let result = match &source {
                Source::Image(image) => std::fs::write(&path, image.bytes()).map_err(|e| e.to_string()),
                Source::Path(from) => std::fs::copy(from, &path).map(|_| ()).map_err(|e| e.to_string()),
                Source::Uri(uri) => match uri.strip_prefix("data:").and_then(|d| d.split_once(";base64,")) {
                    Some((_, data)) => decode_base64(data).ok_or_else(|| "The image data is damaged.".to_owned()).and_then(|b| std::fs::write(&path, b).map_err(|e| e.to_string())),
                    None => Err("Web images open in the browser to save.".to_owned()),
                },
            };
            let _ = cx.update(|window, cx| match result {
                Ok(()) => {
                    let file = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                    window.push_notification(format!("Saved “{file}”"), cx)
                }
                Err(message) => window.push_notification(gpui_kit::component::notification::Notification::error(message).title("Couldn’t save the image"), cx),
            });
        })
        .detach();
}

fn decode_base64(data: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0;
    for c in data.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{MediaKind, Source, decode_base64, reply_media, save_name};

    #[test]
    fn a_reply_s_media_is_found_in_order_without_audio() {
        let root = std::path::Path::new("/repo");
        let text = "![One](https://x.com/a.png) and ![](<shots/b.png> \"t\")\n![song](a.mp3)\n![clip](c.mp4)";
        let found = reply_media(text, Some(root));
        let names: Vec<&str> = found.iter().map(|(_, m)| m.name.as_ref()).collect();
        assert_eq!(names, ["One", "b.png", "clip"]);
        assert_eq!(found[1].1.source.location().as_deref(), Some("/repo/shots/b.png"));
        assert_eq!(found[2].1.kind, MediaKind::Video);
    }

    #[test]
    fn saved_pictures_get_a_name_with_their_type() {
        assert_eq!(save_name("A screenshot", &Source::Uri("https://x/a.jpeg?x=1".into())), "A screenshot.jpeg");
        assert_eq!(save_name("shot.png", &Source::Path("/a/shot.png".into())), "shot.png");
        assert_eq!(decode_base64("aGk=").as_deref(), Some(&b"hi"[..]));
    }

    #[test]
    fn only_pictures_whose_bytes_are_here_offer_save_as() {
        assert!(Source::Path("/a/shot.png".into()).saveable());
        assert!(Source::Uri("data:image/png;base64,aGk=".into()).saveable());
        assert!(!Source::Uri("https://example.com/shot.png".into()).saveable(), "a web picture offers Copy link instead");
    }
}
