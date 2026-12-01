//! Where the palette reaches into a thread: jumping to a message a `#`
//! search found (the find bar opens on the query with the match inside that
//! message as the current one, so it is highlighted and in view, and Enter
//! walks on to the next), opening a file it found, and focusing the
//! terminal.

use gpui_kit::*;
use orbit_proto::{ItemId, Reach};

use super::ThreadView;

impl ThreadView {
    /// Shows the match of `query` inside `item`. Before the timeline has
    /// loaded, it waits for it ([`Self::run_pending_jump`]).
    pub fn jump_to_match(&mut self, item: ItemId, query: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.loaded {
            self.pending_jump = Some((item, query));
            cx.notify();
            return;
        }
        // A hit in an earlier turn still on the host: bring it in first.
        if self.has_earlier(cx) && !self.item_row.contains_key(&item) && !self.folded.contains_key(&item) {
            let then: super::history::AfterEarlier = Box::new(move |this, window, cx| {
                if this.item_row.contains_key(&item) || this.folded.contains_key(&item) {
                    this.jump_to_match(item, query, window, cx);
                }
            });
            self.with_earlier(Reach::Item(item), then, window, cx);
            return;
        }
        // The engine matched regardless of case; so does an all-lowercase
        // find query.
        let query = query.trim().to_lowercase();
        self.open_find(window, cx);
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| input.set_value(query.clone(), window, cx));
        }
        self.search(false, cx);
        let at = self.find.as_ref().and_then(|find| find.hits.iter().position(|hit| hit.item == item));
        match at {
            Some(ix) => {
                if let Some(find) = self.find.as_mut() {
                    find.current = Some(ix);
                }
                self.paint_replies(cx);
                self.reveal(ix, cx);
            }
            // Found in a part the find bar does not search: show the row.
            None => {
                let row = self.row_of(item);
                self.scroller.update(cx, |s, cx| {
                    s.scroll_to_offset(ListOffset { item_ix: row, offset_in_item: px(0.) }, cx);
                });
            }
        }
        cx.notify();
    }

    /// Runs a jump that waited for the timeline; called from `render`.
    pub(super) fn run_pending_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.loaded {
            return;
        }
        let Some((item, query)) = self.pending_jump.take() else { return };
        let view = cx.entity();
        window.defer(cx, move |window, cx| view.update(cx, |this, cx| this.jump_to_match(item, query, window, cx)));
    }
}

impl ThreadView {
    /// Opens a file of the thread's workspace beside the timeline, at
    /// `line` (1-based).
    pub fn open_file(&mut self, path: &str, line: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        self.panels.files.update(cx, |files, cx| files.open_file(path, line, window, cx));
        cx.notify();
    }

    /// Focuses the thread's terminal, opening one when none shows.
    pub fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.terminal.clone().filter(|t| t.read(cx).is_open()) {
            Some(panel) => panel.update(cx, |panel, cx| panel.focus(window, cx)),
            None => self.toggle_terminal(window, cx),
        }
    }
}
