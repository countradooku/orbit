//! The thread's F6 regions (see `crate::regions`): the timeline, the
//! composer, and each open side panel (files, the dock, the preview
//! browser), in that order.

use gpui_kit::*;

use super::ThreadView;
use crate::regions::{Region, Target};

/// The containers of the thread's own regions. Each is tracked by its
/// region's outermost element, so focus anywhere inside counts.
pub(super) struct RegionFocus {
    /// The timeline: entered on the container itself (its ring shows),
    /// from where Tab walks its rows and cards.
    pub timeline: FocusHandle,
    /// The composer with what sits above it (questions, queue).
    pub composer: FocusHandle,
}

impl RegionFocus {
    pub fn new(cx: &mut App) -> Self {
        Self { timeline: cx.focus_handle(), composer: cx.focus_handle() }
    }
}

impl ThreadView {
    /// The regions this thread shows now, in F6 order.
    pub fn regions(view: &Entity<Self>, cx: &App) -> Vec<Target> {
        let this = view.read(cx);
        let mut out = Vec::new();
        if this.loaded && !this.rows.is_empty() {
            out.push(Target::container(Region::Timeline, this.regions.timeline.clone()));
        }
        let entered = view.downgrade();
        out.push(Target::new(Region::Composer, this.regions.composer.clone(), move |window, cx| {
            if let Some(view) = entered.upgrade() {
                ThreadView::focus_composer(&view, window, cx);
            }
        }));
        if this.panels.files.read(cx).is_open() {
            // Entered on the tree, where the arrows move and the selection shows.
            let files = this.panels.files.clone();
            out.push(Target::new(Region::Files, files.focus_handle(cx), move |window, cx| {
                files.update(cx, |files, cx| files.focus_tree(window, cx));
            }));
        }
        if this.panels.dock.read(cx).visible() {
            // The shell when there is one, else the dock itself.
            let (dock, terminal) = (this.panels.dock_focus.clone(), this.terminal.clone());
            out.push(Target::new(Region::Dock, dock.clone(), move |window, cx| match &terminal {
                Some(terminal) => terminal.update(cx, |terminal, cx| terminal.focus(window, cx)),
                None => dock.focus(window, cx),
            }));
        }
        if let Some(browser) = this.browser.as_ref().filter(|_| this.browser_open) {
            out.push(Target::container(Region::Browser, browser.focus_handle(cx)));
        }
        out
    }
}
