//! Settings as palette rows: every page, section and row of Settings, from
//! the index Settings builds of its own pages (`crate::settings::search`),
//! so typing "code font" or "worktree cleanup" opens Settings at that row,
//! scrolled to and ringed, as its own search does.

use std::rc::Rc;

use gpui_kit::*;

pub use crate::settings::search::Entry;

/// Every place the palette can open Settings at.
pub fn entries(cx: &App) -> Rc<Vec<Entry>> {
    crate::settings::search_index(cx)
}

/// The places matching `query`, best first, ranked as Settings' own search
/// ranks them.
pub fn find(query: &str, cx: &App) -> Vec<Entry> {
    let index = entries(cx);
    crate::settings::search::search(query, &index).into_iter().cloned().collect()
}

/// Opens Settings at `entry`.
pub fn open(entry: &Entry, window: &mut Window, cx: &mut App) {
    crate::settings::open_at(entry.target.clone(), window, cx);
}
