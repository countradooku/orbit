//! Videos in a pull request's description. GitHub shows an uploaded video
//! (a bare `user-attachments` address on its own line, a `.mp4` link or a
//! `<video>` tag) as a player; the Markdown view can't play one, so the body
//! is cut around each video and the video gets a card of its own.
//!
//! Play opens the video in a small picture-in-picture window of Orbit's own
//! (the system web view's player, or Chrome's when that engine is chosen),
//! floating above the others so the description stays readable; where
//! pages can't be embedded (Wayland without Chrome) it opens in the
//! browser. The card also opens it in the browser on demand.
//!
//! Cutting a document breaks what one part says about another: a link
//! reference (`[docs][1]` with `[1]: https://…` further down) and a
//! footnote (`[^1]` with `[^1]: …` at the end). Link definitions are
//! invisible, so every part gets them; a footnote reference whose note is
//! in another part reads as the Markdown view draws one (`[1]`, in
//! italics), so it still points at the note below the video. T3 Code lost
//! those links when a video sat between a footnote and its note.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use crate::assets::Lucide;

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
    let uploaded = path.contains("://github.com/user-attachments/assets/") || path.contains("://private-user-images.githubusercontent.com/");
    (uploaded || VIDEO_EXTENSIONS.iter().any(|e| path.ends_with(e))).then_some(url)
}

/// The file name shown on a video's card.
fn video_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    if VIDEO_EXTENSIONS.iter().any(|e| last.to_ascii_lowercase().ends_with(e)) { last.to_owned() } else { "Video".to_owned() }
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

/// Plays `url` in a picture-in-picture window; in the browser where Orbit
/// can't show pages.
fn play(url: &str, name: &str, window: &mut Window, cx: &mut App) {
    match playable(url).filter(|_| orbit_browser::embeds_pages(cx)) {
        Some(address) => {
            if crate::thread::preview_window::open(None, name, vec![address], 0, true, window.window_handle(), cx).is_none() {
                super::ForgeView::open_url(url, cx);
            }
        }
        None => super::ForgeView::open_url(url, cx),
    }
}

/// The description: Markdown with a card for each video, which plays in a
/// picture-in-picture window (the Markdown view has no player).
pub fn render(id: &str, body: &str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let parts = split(body);
    if let [Segment::Markdown(text)] = parts.as_slice() {
        return TextView::markdown(SharedString::from(id.to_owned()), text.clone()).selectable(true).into_any_element();
    }
    v_flex()
        .gap_3()
        .children(parts.into_iter().enumerate().map(|(i, part)| match part {
            Segment::Markdown(text) => TextView::markdown(SharedString::from(format!("{id}-{i}")), text).selectable(true).into_any_element(),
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
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(url.clone())),
                )
                .child({
                    let (url, name) = (url.clone(), name.clone());
                    Button::new(SharedString::from(format!("{id}-play-{i}")))
                        .outline()
                        .xsmall()
                        .icon(Icon::new(IconName::Play))
                        .label("Play")
                        .tooltip("Play it in a picture-in-picture window")
                        .on_click(move |_, window, cx| play(&url, &name, window, cx))
                })
                .child(
                    Button::new(SharedString::from(format!("{id}-browser-{i}")))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ExternalLink))
                        .tooltip("Open it in the browser")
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
