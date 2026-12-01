//! The live edge of the timeline.
//!
//! * The "Scroll to end" pill: shown once the reader is more than a
//!   screen above the end, saying what waits there ("Scroll to end ·
//!   Working · 2 queued"). It comes in over 150ms, standing still with
//!   reduced motion. GPUI Kit's scroller has a jump button of its own, but
//!   it shows on any scroll and carries no label, so it is off here.
//! * How far the end is: each drawn row reports its bounds; rows below the
//!   last drawn one count with the height they had when last drawn.
//! * Where you were: a thread's reading position is remembered when its view
//!   is dropped (only a few stay alive), by the item at the top, and
//!   restored when it opens again.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _};
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use super::rows::Row;

/// How long the pill takes to come in.
const PILL_ENTER: Duration = Duration::from_millis(150);
/// A row never drawn counts as this tall.
const UNKNOWN_ROW: Pixels = px(56.);
/// Threads whose reading position is kept.
const REMEMBERED: usize = 200;

/// A row's identity across re-layouts: its first item, or what it marks.
fn row_key(row: &Row) -> u64 {
    match row {
        Row::Day(ms) => ms ^ (1 << 63),
        Row::Working => u64::MAX,
        Row::Earlier => u64::MAX - 1,
        Row::Fold(fold) => fold.key.0 ^ (1 << 62),
        other => other.items().first().map(|i| i.0).unwrap_or(0),
    }
}

/// What the timeline's rows reported while they were drawn.
#[derive(Default)]
pub(crate) struct TailProbe {
    /// Rows drawn this frame: index and bounds.
    drawn: RefCell<Vec<(usize, Bounds<Pixels>)>>,
    /// Heights rows had when last drawn, by [`row_key`].
    heights: RefCell<HashMap<u64, Pixels>>,
    /// The reader is more than a screen above the end.
    far: Cell<bool>,
}

impl TailProbe {
    /// A row was laid out at `bounds`.
    pub fn drawn(&self, ix: usize, bounds: Bounds<Pixels>) {
        self.drawn.borrow_mut().push((ix, bounds));
    }

    /// The scroller's viewport was laid out: works out how far the end is.
    /// Returns true when the pill should appear or go.
    pub fn settle(&self, rows: &[Row], viewport: Bounds<Pixels>) -> bool {
        let drawn = std::mem::take(&mut *self.drawn.borrow_mut());
        let Some(&(last_ix, last)) = drawn.iter().max_by_key(|(ix, _)| *ix) else { return false };
        let mut heights = self.heights.borrow_mut();
        for (ix, bounds) in &drawn {
            if let Some(row) = rows.get(*ix) {
                heights.insert(row_key(row), bounds.size.height);
            }
        }
        let below: Pixels = rows.iter().skip(last_ix + 1).map(|r| heights.get(&row_key(r)).copied().unwrap_or(UNKNOWN_ROW)).sum();
        let far = distance_to_end(last.bottom(), viewport.bottom(), below) > viewport.size.height;
        let changed = far != self.far.get();
        self.far.set(far);
        changed
    }

    pub fn far(&self) -> bool {
        self.far.get()
    }

    pub fn reset(&self) {
        self.far.set(false);
        self.drawn.borrow_mut().clear();
    }
}

/// How far below the viewport's bottom the end lies: what is left of the
/// last drawn row, plus the rows below it.
pub fn distance_to_end(last_bottom: Pixels, viewport_bottom: Pixels, below: Pixels) -> Pixels {
    (last_bottom - viewport_bottom).max(px(0.)) + below
}

/// The pill's words: where it takes you and what waits there.
pub fn pill_label(working: bool, queued: u32) -> String {
    let mut label = "Scroll to end".to_owned();
    if working {
        label.push_str(" · Working");
    }
    if queued > 0 {
        label.push_str(&format!(" · {queued} queued"));
    }
    label
}

/// A thread's reading position: the item at the top of the viewport and
/// how far into its row, or at the end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Position {
    End,
    At { item: ItemId, offset: Pixels },
}

#[derive(Default)]
struct Positions(HashMap<ThreadId, Position>, Vec<ThreadId>);

impl Global for Positions {}

pub(crate) fn remembered(thread: ThreadId, cx: &App) -> Option<Position> {
    cx.try_global::<Positions>().and_then(|p| p.0.get(&thread)).copied()
}

pub(crate) fn remember(thread: ThreadId, position: Position, cx: &mut App) {
    let positions = cx.default_global::<Positions>();
    positions.1.retain(|t| *t != thread);
    positions.1.push(thread);
    positions.0.insert(thread, position);
    if positions.1.len() > REMEMBERED {
        let oldest = positions.1.remove(0);
        positions.0.remove(&oldest);
    }
}

impl ThreadView {
    /// Where the reader is, by item.
    pub(crate) fn reading_position(&self, cx: &App) -> Position {
        let scroller = self.scroller.read(cx);
        if scroller.is_following_tail() || !scroller.is_scrolled_up() {
            return Position::End;
        }
        let top = scroller.logical_scroll_top();
        match self.rows.get(top.item_ix).and_then(|r| r.items().first().copied()) {
            Some(item) => Position::At { item, offset: top.offset_in_item },
            None => Position::End,
        }
    }

    /// Puts the reader back where they were when this thread's view was
    /// last dropped.
    pub(crate) fn restore_position(&mut self, cx: &mut Context<Self>) {
        let Some(Position::At { item, offset }) = remembered(self.id, cx) else { return };
        let Some(&row) = self.item_row.get(&item).or_else(|| self.folded.get(&item).and_then(|k| self.item_row.get(k))) else {
            // In an earlier turn still on the host: bring it in, then come
            // back here (once; an item since removed stays lost).
            if !self.restore_paged && self.has_earlier(cx) {
                self.restore_paged = true;
                self.position_restored = false;
                self.load_earlier(Reach::Item(item), cx);
            }
            return;
        };
        self.scroller.update(cx, |s, cx| {
            s.scroll_to_offset(ListOffset { item_ix: row, offset_in_item: offset }, cx);
        });
    }

    pub(crate) fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.tail.reset();
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        cx.notify();
    }

    /// The pill, when the reader is more than a screen above the end.
    pub(crate) fn render_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.tail.far() || self.rows.is_empty() {
            return None;
        }
        let queued = self.thread(cx).map(|t| t.queued).unwrap_or(0);
        let label = pill_label(self.busy, queued);
        let theme = cx.theme().clone();
        let pill = div().absolute().left_0().right_0().bottom_3().flex().justify_center().child(
            Button::new("scroll-to-end")
                .small()
                .icon(IconName::ArrowDown)
                .label(label)
                .rounded(theme.radius_full())
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .shadow(crate::theme::elevation(cx))
                .tooltip("Back to the latest")
                .on_click(cx.listener(|this, _, _, cx| this.scroll_to_end(cx))),
        );
        let enter = Animation::new(PILL_ENTER).with_easing(ease_out_quint());
        Some(crate::ui::animate(pill, "scroll-to-end-pill", enter, 1., |pill, t| pill.opacity(t).mb(px(6. * (1. - t))), cx))
    }
}

/// The probe and the rows it measures, for the timeline's prepaint hooks.
pub(crate) fn probe(view: &ThreadView) -> (Rc<TailProbe>, Rc<Vec<Row>>) {
    (view.tail.clone(), view.rows.clone())
}

#[cfg(test)]
mod tests {
    use super::{distance_to_end, pill_label};
    use gpui_kit::px;

    #[test]
    fn the_pill_says_what_waits_at_the_end() {
        assert_eq!(pill_label(false, 0), "Scroll to end");
        assert_eq!(pill_label(true, 0), "Scroll to end · Working");
        assert_eq!(pill_label(true, 2), "Scroll to end · Working · 2 queued");
        assert_eq!(pill_label(false, 1), "Scroll to end · 1 queued");
    }

    #[test]
    fn the_end_is_what_is_left_of_the_last_row_and_the_rows_below() {
        assert_eq!(distance_to_end(px(900.), px(700.), px(0.)), px(200.));
        assert_eq!(distance_to_end(px(650.), px(700.), px(0.)), px(0.), "the last row ends inside the view");
        assert_eq!(distance_to_end(px(900.), px(700.), px(1000.)), px(1200.));
    }
}

/// Row 359: opening a disclosure (a work log, a long message) above or at
/// the reader re-measures only that row, and the reader's position holds.
#[cfg(test)]
mod anchoring {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Pixels, Render, Styled as _, TestAppContext, Window,
        WindowBounds, WindowOptions, div, px, size,
    };

    struct Timeline {
        scroller: Entity<MessageScrollerState>,
        heights: Rc<RefCell<Vec<Pixels>>>,
    }

    impl Render for Timeline {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let heights = self.heights.clone();
            div().size_full().child(
                MessageScroller::new("timeline", self.scroller.clone(), move |ix, _, _| div().w_full().h(heights.borrow()[ix]))
                    .jump_button(false)
                    .size_full(),
            )
        }
    }

    #[gpui_kit::test]
    fn opening_a_row_keeps_the_reader_where_they_were(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let heights = Rc::new(RefCell::new(vec![px(80.); 40]));
        let (window, view) = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(Default::default(), size(px(600.), px(400.))))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| {
                cx.new(|cx| Timeline { scroller: cx.new(|cx| MessageScrollerState::new(40, cx)), heights: heights.clone() })
            })
            .expect("open a test window")
        });
        let draw = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| window.render_frame(cx)).unwrap();
            cx.run_until_parked();
        };
        draw(cx);
        let scroller = cx.update(|cx| view.read(cx).scroller.clone());
        cx.update(|cx| scroller.update(cx, |s, cx| s.scroll_to_offset(gpui_kit::ListOffset { item_ix: 20, offset_in_item: px(30.) }, cx)));
        draw(cx);
        let before = cx.update(|cx| scroller.read(cx).logical_scroll_top());
        assert_eq!((before.item_ix, before.offset_in_item), (20, px(30.)));

        // A work log above the reader opens: it grows by 300px.
        heights.borrow_mut()[18] = px(380.);
        cx.update(|cx| scroller.update(cx, |s, cx| s.remeasure_items(18..19, cx)));
        draw(cx);
        let after = cx.update(|cx| scroller.read(cx).logical_scroll_top());
        assert_eq!((after.item_ix, after.offset_in_item), (20, px(30.)), "the row being read stays at the top");

        // The row being read opens: its top stays put.
        heights.borrow_mut()[20] = px(500.);
        cx.update(|cx| scroller.update(cx, |s, cx| s.remeasure_items(20..21, cx)));
        draw(cx);
        let after = cx.update(|cx| scroller.read(cx).logical_scroll_top());
        assert_eq!((after.item_ix, after.offset_in_item), (20, px(30.)));
    }
}
