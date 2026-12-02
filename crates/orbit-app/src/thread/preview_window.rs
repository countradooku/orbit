//! The preview in a window of its own: popped out of a thread (a normal
//! window), or picture-in-picture (a small window that floats above the
//! others). It reopens the thread's tabs; what is picked, captured,
//! recorded or annotated there still goes to the thread's composer.

use gpui_kit::*;
use orbit_browser::{BrowserEvent, BrowserTabs, Url};
use orbit_proto::ThreadId;

/// A picture-in-picture window's size.
const PIP_SIZE: (f32, f32) = (480., 320.);
/// A popped-out window's size.
const WINDOW_SIZE: (f32, f32) = (1100., 780.);

/// The view of a preview window: the tabs, and where captures go.
pub struct PreviewWindow {
    tabs: Entity<BrowserTabs>,
    _events: Subscription,
}

impl PreviewWindow {
    /// The tabs shown.
    pub fn tabs(&self) -> &Entity<BrowserTabs> {
        &self.tabs
    }
}

impl Render for PreviewWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.tabs.clone())
    }
}

/// What a preview window is called.
pub fn window_title(thread_title: &str, floating: bool) -> String {
    let what = if floating { "Picture in picture" } else { "Preview" };
    if thread_title.trim().is_empty() { what.to_owned() } else { format!("{what} · {}", thread_title.trim()) }
}

/// Opens `urls` (showing `active`) in a preview window for `thread`;
/// `floating` makes it a small picture-in-picture window above the others.
/// `main` is the window of the thread's composer.
pub fn open(
    thread: ThreadId,
    thread_title: &str,
    urls: Vec<Url>,
    active: usize,
    floating: bool,
    main: AnyWindowHandle,
    cx: &mut App,
) -> Option<Entity<PreviewWindow>> {
    let (width, height) = if floating { PIP_SIZE } else { WINDOW_SIZE };
    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    let title = window_title(thread_title, floating);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some(title.clone().into()), ..Default::default() }),
        kind: if floating { WindowKind::Floating } else { WindowKind::Normal },
        window_min_size: Some(size(px(240.), px(160.))),
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(&title);
        cx.new(|cx| {
            let tabs = cx.new(|cx| BrowserTabs::new(window, cx));
            tabs.update(cx, |tabs, cx| {
                tabs.set_pops_out(false, cx);
                tabs.restore(urls, active, window, cx);
                tabs.set_visible(true, cx);
            });
            let events = cx.subscribe(&tabs, move |_, _, event: &BrowserEvent, cx| {
                if let BrowserEvent::Captured(capture) = event {
                    let chip = super::browser::capture_chip(capture);
                    let _ = main.update(cx, |_, window, cx| {
                        crate::composer::Composer::add_context_to(thread, vec![chip], window, cx);
                    });
                }
            });
            PreviewWindow { tabs, _events: events }
        })
    });
    match opened {
        Ok((_, view)) => Some(view),
        Err(err) => {
            log::warn!("opening the preview window: {err:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn preview_windows_say_what_they_are() {
        assert_eq!(super::window_title("Fix the header", false), "Preview · Fix the header");
        assert_eq!(super::window_title(" ", true), "Picture in picture");
    }
}
