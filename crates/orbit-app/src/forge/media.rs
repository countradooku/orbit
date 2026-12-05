//! Videos in a pull request's description. GitHub shows an uploaded video
//! (a bare `user-attachments` address on its own line, a `.mp4` link or a
//! `<video>` tag) as a player; the Markdown view can't play one, so the body
//! is cut around each video and the video gets a player of its own.
//!
//! The player plays it in place ([`crate::video`]: the system decodes,
//! Orbit draws the frames), with Picture in picture (the floating window
//! the description used before) and Open in browser. An upload to the
//! host (`github.com/user-attachments/assets/…`) is fetched on Play by the
//! forge, with the host's own sign-in, into a cache file: a private
//! repository's video plays without signing in to anything. Where videos
//! can't play inside Orbit (Linux without GStreamer) the video gets a card
//! whose Play opens that window instead (the system web view's player, or
//! Chrome's; the browser where pages can't be embedded).
//!
//! Cutting a document breaks what one part says about another: a link
//! reference (`[docs][1]` with `[1]: https://…` further down) and a
//! footnote (`[^1]` with `[^1]: …` at the end). Link definitions are
//! invisible, so every part gets them; a footnote reference whose note is
//! in another part reads as the Markdown view draws one (`[1]`, in
//! italics), so it still points at the note below the video. T3 Code lost
//! those links when a video sat between a footnote and its note.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use crate::assets::Lucide;
use crate::t;
use crate::ui::NamedTooltip as _;

/// A run of the description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Markdown(String),
    Video { url: String, name: String },
}

const VIDEO_EXTENSIONS: [&str; 4] = [".mp4", ".mov", ".webm", ".m4v"];

/// The video a line stands for, when it is one on its own.
fn video_url(line: &str) -> Option<String> {
    let line = line.trim();
    let url = if let Some(rest) = line.strip_prefix("<video") {
        let at = rest.find("src=")? + 4;
        let rest = &rest[at..];
        let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        rest[1..].split(quote).next()?.to_owned()
    } else {
        line.to_owned()
    };
    if url.contains(char::is_whitespace) || !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    (is_upload(&url) || VIDEO_EXTENSIONS.iter().any(|e| path.ends_with(e))).then_some(url)
}

/// A video uploaded to the host, which needs its sign-in in a private
/// repository: the forge fetches it.
fn is_upload(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    path.contains("://github.com/user-attachments/assets/") || path.contains("://private-user-images.githubusercontent.com/")
}

/// The file name shown on a video's card.
fn video_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    if VIDEO_EXTENSIONS.iter().any(|e| last.to_ascii_lowercase().ends_with(e)) { last.to_owned() } else { "Video".to_owned() }
}

/// The site a video plays from, for its card under the file name: the
/// site's name (`cdn.example.com`), never the whole address. `None` for an
/// upload to the host, which the card names in words instead.
fn video_site(url: &str) -> Option<String> {
    if is_upload(url) {
        return None;
    }
    let host = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url).split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    Some(host.strip_prefix("www.").unwrap_or(host).to_owned())
}

/// `[label]: url` (not a footnote's `[^id]:`).
fn is_link_definition(line: &str) -> bool {
    let t = line.trim_start();
    line.len() - t.len() <= 3 && t.starts_with('[') && !t.starts_with("[^") && t.find("]:").is_some_and(|at| at > 1)
}

/// `[^id]: note` → `id`.
fn footnote_definition(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let rest = t.strip_prefix("[^")?;
    let (id, _) = rest.split_once("]:")?;
    (!id.is_empty()).then_some(id)
}

/// Cuts `body` around its videos. A body without one is one segment, as
/// written.
pub fn split(body: &str) -> Vec<Segment> {
    let mut parts: Vec<Segment> = Vec::new();
    let mut current = String::new();
    let mut fenced = false;
    for line in body.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
        }
        match (!fenced).then(|| video_url(line)).flatten() {
            Some(url) => {
                if !current.trim().is_empty() {
                    parts.push(Segment::Markdown(std::mem::take(&mut current)));
                }
                current.clear();
                // (Blank lines around a video belong to neither part.)
                let name = video_name(&url);
                parts.push(Segment::Video { url, name });
            }
            None => {
                current.push_str(line);
                current.push('\n');
            }
        }
    }
    if !current.trim().is_empty() {
        parts.push(Segment::Markdown(current));
    }
    if !parts.iter().any(|p| matches!(p, Segment::Video { .. })) {
        return vec![Segment::Markdown(body.to_owned())];
    }
    // What one part says about another.
    let definitions: Vec<String> = body.lines().filter(|l| is_link_definition(l)).map(str::to_owned).collect();
    let notes: Vec<String> = body.lines().filter_map(footnote_definition).map(str::to_owned).collect();
    for part in &mut parts {
        let Segment::Markdown(text) = part else { continue };
        let own: Vec<&str> = text.lines().filter_map(footnote_definition).collect();
        let mut fixed = text.clone();
        for id in notes.iter().filter(|id| !own.contains(&id.as_str())) {
            fixed = fixed.replace(&format!("[^{id}]"), &format!("*[{id}]*"));
        }
        let missing: Vec<&String> = definitions.iter().filter(|d| !text.lines().any(|l| l == d.as_str())).collect();
        if !missing.is_empty() {
            fixed.push('\n');
            for d in missing {
                fixed.push_str(d);
                fixed.push('\n');
            }
        }
        *text = fixed;
    }
    parts
}

/// The address Play opens in Orbit's player window: a web address only.
pub fn playable(url: &str) -> Option<orbit_browser::Url> {
    let lower = url.trim().to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return None;
    }
    orbit_browser::parse_address(url).ok()
}

/// Asks the forge where an upload downloads from with the host's sign-in
/// (`ForgeCommand::MediaAddress`).
pub type Resolve = Rc<dyn Fn(String, &mut App) -> Task<Result<String, String>>>;

/// The player for a video: fetched through `resolve` when it is the host's
/// upload.
fn player_spec(url: &str, name: &str, resolve: Option<&Resolve>) -> crate::video::VideoSpec {
    let spec = crate::video::VideoSpec::new(url, name);
    match resolve.filter(|_| is_upload(url)) {
        Some(resolve) => {
            let (resolve, address) = (resolve.clone(), url.to_owned());
            spec.fetched(Rc::new(move |progress, cx: &mut App| {
                let signed = resolve(address.clone(), cx);
                let address = address.clone();
                cx.spawn(async move |_| {
                    let signed = signed.await?;
                    crate::video::download_to_cache(address, signed, progress).await
                })
            }))
        }
        None => spec,
    }
}

/// The description: Markdown with a player for each video (a card that
/// pops it out where videos can't play inside Orbit).
pub fn render(id: &str, body: &str, resolve: Option<Resolve>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let parts = split(body);
    if let [Segment::Markdown(text)] = parts.as_slice() {
        return TextView::markdown(SharedString::from(id.to_owned()), text.clone()).selectable(true).into_any_element();
    }
    let inline = crate::video::available();
    v_flex()
        .gap_3()
        .children(parts.into_iter().enumerate().map(|(i, part)| match part {
            Segment::Markdown(text) => TextView::markdown(SharedString::from(format!("{id}-{i}")), text).selectable(true).into_any_element(),
            Segment::Video { url, name } if inline => {
                crate::video::InlineVideo::new(SharedString::from(format!("{id}-video-{i}")), player_spec(&url, &name, resolve.as_ref())).into_any_element()
            }
            Segment::Video { url, name } => h_flex()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .child(Icon::new(Lucide::Video).text_color(theme.muted_foreground))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(name.clone()))
                        // Where it plays from, not the whole address.
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(video_site(&url).unwrap_or_else(|| t!("video.github_upload").to_owned())),
                        ),
                )
                .child({
                    let (url, name) = (url.clone(), name.clone());
                    Button::new(SharedString::from(format!("{id}-play-{i}")))
                        .outline()
                        .xsmall()
                        .icon(Icon::new(IconName::Play))
                        .label(t!("video.play"))
                        .tooltip(t!("video.picture_in_picture"))
                        .on_click(move |_, window, cx| crate::video::pop_out(&url, &name, window, cx))
                })
                .child(
                    Button::new(SharedString::from(format!("{id}-browser-{i}")))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ExternalLink))
                        .named_tooltip(t!("video.open_in_browser"))
                        .on_click(move |_, _, cx| super::ForgeView::open_url(&url, cx)),
                )
                .into_any_element(),
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Segment, playable, split, video_url};

    const VIDEO: &str = "https://github.com/user-attachments/assets/1b2c3d4e-0000-4000-8000-000000000000";

    #[test]
    fn play_opens_web_addresses_only() {
        assert_eq!(playable(VIDEO).map(|u| u.to_string()), Some(VIDEO.to_owned()));
        assert!(playable("https://cdn.example.com/demo.mp4").is_some());
        assert!(playable("file:///etc/passwd").is_none());
        assert!(playable("javascript:alert(1)").is_none());
    }

    #[test]
    fn a_body_without_video_stays_whole() {
        let body = "Fixes it[^1].\n\n[^1]: Mostly.\n";
        assert_eq!(split(body), [Segment::Markdown(body.to_owned())]);
        // A video address inside a code block is code.
        let fenced = format!("```\n{VIDEO}\n```\n");
        assert_eq!(split(&fenced), [Segment::Markdown(fenced.clone())]);
    }

    #[test]
    fn videos_get_cards_of_their_own() {
        let body = format!("Before\n\n{VIDEO}\n\nAfter\n<video src=\"https://cdn.example.com/demo.mp4\" controls></video>\n");
        let parts = split(&body);
        assert_eq!(parts.len(), 4, "{parts:?}");
        assert_eq!(parts[1], Segment::Video { url: VIDEO.into(), name: "Video".into() });
        assert_eq!(parts[3], Segment::Video { url: "https://cdn.example.com/demo.mp4".into(), name: "demo.mp4".into() });
        assert!(matches!(&parts[2], Segment::Markdown(t) if t.trim() == "After"));
        // Not a video: an image, a page, a sentence with an address in it.
        assert_eq!(video_url("https://example.com/shot.png"), None);
        assert_eq!(video_url("See https://example.com/a.mp4 here"), None);
        // The card names the site, not the address; an upload in words.
        assert_eq!(super::video_site(VIDEO), None);
        assert_eq!(super::video_site("https://www.example.com/clips/demo.mp4?t=3").as_deref(), Some("example.com"));
        assert_eq!(super::video_site("https://cdn.example.com/demo.mp4").as_deref(), Some("cdn.example.com"));
    }

    #[test]
    fn a_footnote_still_points_at_its_note_across_a_video() {
        let body = format!("Faster search[^speed], see [the docs][d].\n\n{VIDEO}\n\n[^speed]: Twice as fast.\n\n[d]: https://example.com/docs\n");
        let parts = split(&body);
        let Segment::Markdown(first) = &parts[0] else { panic!("{parts:?}") };
        // Without its note in the same part, `[^speed]` would show as typed.
        assert!(first.contains("*[speed]*"), "{first}");
        assert!(!first.contains("[^speed]"), "{first}");
        // The link definition comes along, so `[the docs][d]` still links.
        assert!(first.contains("[d]: https://example.com/docs"), "{first}");
        let Segment::Markdown(last) = &parts[2] else { panic!("{parts:?}") };
        assert!(last.contains("[^speed]: Twice as fast."), "{last}");
        assert_eq!(last.matches("[d]: https://example.com/docs").count(), 1, "{last}");
    }
}
