//! Tablets: a split view when there is room.
//!
//! On a phone (and an iPad in Slide Over or a narrow Split View) the app
//! is one screen at a time: the tabs, with pages pushed over them. With
//! room (a regular width of at least [`SPLIT_MIN`] points: an iPad, an
//! Android tablet, a foldable open, a Mac window), the current tab becomes
//! a sidebar and the thread opens beside it instead of over it, as on the
//! desktop. From [`PANEL_MIN`] points the thread's Changes can sit in a
//! side panel next to its timeline. Changing size (rotating, resizing the
//! window, unfolding) keeps the open thread open.

use nsh_base::theme;
use nsh_core::platform::SizeClass;
use nsh_core::prelude::*;

use crate::store::{Route, Store};
use crate::thread::thread_view;
use crate::ui::{caption, header, is_mobile, text_button};

/// The narrowest regular width that splits.
pub const SPLIT_MIN: f32 = 700.0;
/// The narrowest width with a side panel beside the timeline.
pub const PANEL_MIN: f32 = 1180.0;
/// The sidebar's width when split.
pub const SIDEBAR_WIDTH: f32 = 360.0;
/// The side panel's width.
pub const PANEL_WIDTH: f32 = 420.0;

/// How the app is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    /// One screen at a time (a phone).
    #[default]
    Stack,
    /// The tab as a sidebar, the thread beside it.
    Split,
    /// The same, with room for the thread's Changes beside its timeline.
    SplitPanel,
}

impl Layout {
    pub fn is_split(self) -> bool {
        self != Layout::Stack
    }
}

/// The layout for a surface `width` points wide, of size class `class`.
pub fn layout_for(width: f32, class: SizeClass) -> Layout {
    if class == SizeClass::Compact || width < SPLIT_MIN {
        Layout::Stack
    } else if width < PANEL_MIN {
        Layout::Split
    } else {
        Layout::SplitPanel
    }
}

/// What changes when the layout goes from one to another: the thread a
/// stack shows on top becomes the split's selected thread, and back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reflow {
    /// Select this thread beside the sidebar (it was the stack's top page).
    Select(u64),
    /// Push this thread (it was selected beside the sidebar).
    Push(u64),
    Nothing,
}

/// The reflow for going from `before` to `now` with `routes` (bottom to
/// top) and `selected`.
pub fn reflow(before: Layout, now: Layout, routes: &[Route], selected: Option<u64>) -> Reflow {
    match (before.is_split(), now.is_split()) {
        (false, true) => match routes.last() {
            Some(Route::Thread(id)) => Reflow::Select(*id),
            _ => Reflow::Nothing,
        },
        (true, false) => match selected {
            Some(id) if !routes.contains(&Route::Thread(id)) => Reflow::Push(id),
            _ => Reflow::Nothing,
        },
        _ => Reflow::Nothing,
    }
}

/// Keeps `store.layout` current with the surface and moves the open
/// thread between the stack and the split as it changes.
pub fn follow(store: Store) {
    effect(move || {
        let now = layout_for(window().width.0, horizontal_size_class());
        let before = store.layout.get_untracked();
        if now == before {
            return;
        }
        let change = store.routes.with_untracked(|routes| reflow(before, now, routes, store.selected.get_untracked()));
        store.layout.set(now);
        match change {
            Reflow::Select(id) => {
                // Off the stack without closing its timeline, then beside.
                store.routes.update(|r| {
                    r.pop();
                });
                store.select(id);
            }
            Reflow::Push(id) => {
                store.selected.set(None);
                store.routes.update(|r| r.push(Route::Thread(id)));
            }
            Reflow::Nothing => {}
        }
    });
}

/// The home page split: the tab as a sidebar, the selected thread beside
/// it, and, with room, its Changes beside that.
pub fn split_home(tab: impl Fn() -> AnyElement + 'static) -> impl IntoElement {
    let store = Store::get();
    view()
        .flex_1()
        .flex_row()
        .child(
            view()
                .test_id("sidebar")
                .w(px(SIDEBAR_WIDTH))
                .border_r_1()
                .border_color(move || theme().border)
                .child(dynamic(tab)),
        )
        .child(dynamic(move || match store.selected.get() {
            Some(id) => detail(id).into_element(),
            None => view()
                .flex_1()
                .items_center()
                .justify_center()
                .p_6()
                .child(caption("Choose a thread, or answer what needs you in the Inbox."))
                .into_element(),
        }))
}

/// The selected thread beside the sidebar.
fn detail(id: u64) -> impl IntoElement {
    let store = Store::get();
    let title = move || {
        store.threads.with(|t| t.iter().find(|r| r.id == id).map(|r| r.title.clone())).unwrap_or_else(|| "Thread".to_owned())
    };
    let panel_open = move || store.side_panel.get() && store.layout.get() == Layout::SplitPanel;
    view()
        .flex_1()
        .test_id("detail")
        .flex_row()
        .child(
            view()
                .flex_1()
                .child(when(|| !is_mobile(), move || header(move || SharedString::from(title()), None)))
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .px_2()
                        .border_b_1()
                        .border_color(move || theme().border)
                        .child(text_button("Changes", move || {
                            if store.layout.get_untracked() == Layout::SplitPanel {
                                store.side_panel.update(|open| *open = !*open);
                            } else {
                                store.push(Route::Review(id));
                            }
                        }))
                        .child(text_button("Files", move || store.push(Route::Files(id, String::new()))))
                        .child(text_button("Terminal", move || store.push(Route::Terminals(id)))),
                )
                .child(thread_view(id))
                .child(crate::composer::composer_bar(id)),
        )
        .child(when(panel_open, move || {
            view()
                .test_id("side-panel")
                .w(px(PANEL_WIDTH))
                .border_l_1()
                .border_color(move || theme().border)
                .child(crate::review::review_view(id))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_decides_the_layout() {
        assert_eq!(layout_for(390.0, SizeClass::Compact), Layout::Stack);
        // An iPad in Slide Over: wide enough by points, compact by class.
        assert_eq!(layout_for(820.0, SizeClass::Compact), Layout::Stack);
        assert_eq!(layout_for(600.0, SizeClass::Regular), Layout::Stack);
        assert_eq!(layout_for(820.0, SizeClass::Regular), Layout::Split);
        assert_eq!(layout_for(1366.0, SizeClass::Regular), Layout::SplitPanel);
    }

    #[test]
    fn the_open_thread_moves_between_the_stack_and_the_split() {
        let stack = vec![Route::Home, Route::Thread(7)];
        assert_eq!(reflow(Layout::Stack, Layout::Split, &stack, None), Reflow::Select(7));
        assert_eq!(reflow(Layout::Stack, Layout::Split, &[Route::Home, Route::Usage], None), Reflow::Nothing);
        assert_eq!(reflow(Layout::Split, Layout::Stack, &[Route::Home], Some(7)), Reflow::Push(7));
        assert_eq!(reflow(Layout::Split, Layout::Stack, &[Route::Home], None), Reflow::Nothing);
        assert_eq!(reflow(Layout::Split, Layout::SplitPanel, &[Route::Home], Some(7)), Reflow::Nothing);
    }
}
