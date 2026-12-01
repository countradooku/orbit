//! Earlier turns of a long thread.
//!
//! A thread opens with its newest page of whole turns (about ten of your
//! turns; `AppState::fetch_timeline`), so a 13,000-item thread opens as
//! fast as a short one. The rest stays on the host until something needs
//! it:
//!
//! * scrolling to the top: the "Load earlier turns" row at the head of the
//!   timeline pages the next turns in as soon as it is drawn, and keeps
//!   what the reader was looking at in place;
//! * a failed page: the row says why, with **Try again**;
//! * find in thread, a palette search hit in an earlier turn, a remembered
//!   reading position and **Copy as Markdown** read as far back as they
//!   need (`Reach::All` or `Reach::Item`), then carry on.
//!
//! Editing or forking from a message works on what is shown; the host
//! holds the whole thread, so neither needs the earlier turns here.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;

/// Where paging earlier turns in stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum History {
    #[default]
    Idle,
    Loading,
    /// The last page could not be read: why.
    Failed(SharedString),
}

/// What waits for earlier turns to arrive.
pub(crate) type AfterEarlier = Box<dyn FnOnce(&mut ThreadView, &mut Window, &mut Context<ThreadView>)>;

impl ThreadView {
    /// Turns before the oldest one shown are still on the host.
    pub(crate) fn has_earlier(&self, cx: &App) -> bool {
        self.app.read(cx).state().timeline(self.id).is_some_and(|t| t.earlier().is_some())
    }

    /// Pages earlier turns in, as far back as `reach`; nothing when they
    /// are all in or a page is already on its way (it is asked for again
    /// once that one lands, when `then` still needs more).
    pub(crate) fn load_earlier(&mut self, reach: Reach, cx: &mut Context<Self>) {
        if self.history == History::Loading || !self.has_earlier(cx) {
            return;
        }
        self.history = History::Loading;
        let task = self.app.update(cx, |app, cx| app.load_earlier(self.id, reach, cx));
        self.history_task = cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    // The reply came before its mark: the page lands with
                    // the mark (`on_earlier`), and until then it is still
                    // loading, so the row doesn't ask for it again.
                    Ok(()) => {
                        let landing = this.app.read(cx).state().paging_earlier(this.id);
                        if this.history == History::Loading && !landing {
                            this.history = History::Idle;
                        }
                    }
                    Err(message) => {
                        this.history = History::Failed(message.into());
                        this.after_earlier.clear();
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    /// Runs `then` with the turns back to `reach` in: now, when they are
    /// already, or once they arrive.
    pub(crate) fn with_earlier(&mut self, reach: Reach, then: AfterEarlier, window: &mut Window, cx: &mut Context<Self>) {
        if !self.needs(reach, cx) {
            then(self, window, cx);
            return;
        }
        self.after_earlier.push((reach, then));
        if matches!(self.history, History::Failed(_)) {
            self.history = History::Idle;
        }
        self.load_earlier(reach, cx);
    }

    /// Whether turns back to `reach` are still on the host.
    fn needs(&self, reach: Reach, cx: &App) -> bool {
        match reach {
            Reach::Page | Reach::All => self.has_earlier(cx),
            Reach::Item(item) => {
                self.has_earlier(cx) && self.app.read(cx).state().timeline(self.id).is_some_and(|t| t.get(item).is_none())
            }
        }
    }

    /// A page of earlier turns landed: lays the rows out again with the
    /// reader's place kept, then runs what waited for it.
    pub(super) fn on_earlier(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history == History::Loading {
            self.history = History::Idle;
        }
        let anchor = self.anchor(cx);
        let restoring = !self.position_restored;
        // The find bar's current match, which the new turns move.
        let current = self.find.as_ref().map(|f| f.current.and_then(|ix| f.hits.get(ix).cloned()));
        let started = std::time::Instant::now();
        self.rebuild(false, cx);
        self.log_layout("earlier turns", started, cx);
        match current {
            Some(Some(hit)) => {
                if let Some(find) = self.find.as_mut() {
                    find.current = find.hits.iter().position(|h| *h == hit).or(find.current);
                }
                self.paint_replies(cx);
            }
            // Nothing matched in the newest turns: show the nearest match
            // the earlier ones brought.
            Some(None) => {
                self.search(true, cx);
                return self.run_after_earlier(window, cx);
            }
            None => {}
        }
        if let Some((item, offset)) = anchor.filter(|_| !restoring)
            && let Some(&row) = self.item_row.get(&item)
        {
            self.scroller.update(cx, |s, cx| {
                s.scroll_to_offset(ListOffset { item_ix: row, offset_in_item: offset }, cx);
            });
        }
        self.run_after_earlier(window, cx);
    }

    /// Runs what waited for earlier turns, now that a page landed; asks
    /// for more when something still needs them.
    fn run_after_earlier(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = std::mem::take(&mut self.after_earlier);
        let mut still = Vec::new();
        for (reach, then) in waiting {
            if self.needs(reach, cx) {
                still.push((reach, then));
            } else {
                then(self, window, cx);
            }
        }
        if let Some(&(reach, _)) = still.first() {
            self.after_earlier = still;
            self.load_earlier(reach, cx);
        }
        cx.notify();
    }

    /// With `ORBIT_TIMELINE_PERF=<file>`, appends how long laying the rows
    /// out took (`started` → now), for how many items, and how long after
    /// the view was made: for measuring long threads.
    pub(super) fn log_layout(&self, what: &str, started: std::time::Instant, cx: &App) {
        let Some(path) = std::env::var_os("ORBIT_TIMELINE_PERF") else { return };
        let items = self.app.read(cx).state().timeline(self.id).map(|t| t.items().len()).unwrap_or(0);
        let line = format!(
            "{} {what}: {items} items, {} rows laid out in {:.2} ms, {:.1} ms after the view was made\n",
            self.id,
            self.rows.len(),
            started.elapsed().as_secs_f64() * 1e3,
            self.created.elapsed().as_secs_f64() * 1e3,
        );
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(line.as_bytes());
        }
    }

    /// The item at the top of the view and how far into its row, so a page
    /// added above leaves it where it is. `None` while the view follows
    /// the live edge (it stays there).
    fn anchor(&self, cx: &App) -> Option<(ItemId, Pixels)> {
        let scroller = self.scroller.read(cx);
        if scroller.is_following_tail() {
            return None;
        }
        let top = scroller.logical_scroll_top();
        // The "Load earlier" row has no item: hold on to the row under it.
        let (ix, offset) = match self.rows.get(top.item_ix) {
            Some(super::Row::Earlier) => (top.item_ix + 1, px(0.)),
            _ => (top.item_ix, top.offset_in_item),
        };
        let row = self.rows.get(ix)?;
        let item = match row {
            super::Row::Fold(fold) => fold.key,
            other => *other.items().first()?,
        };
        Some((item, offset))
    }
}

/// The row at the head of a timeline whose earlier turns are on the host.
/// Drawn, it asks for them: scrolling to the top is the request.
pub(super) fn render(view: &Entity<ThreadView>, window: &mut Window, cx: &mut App) -> AnyElement {
    let this = view.read(cx);
    let theme = cx.theme().clone();
    let history = this.history.clone();
    if history == History::Idle {
        let view = view.clone();
        window.defer(cx, move |_, cx| view.update(cx, |this, cx| this.load_earlier(Reach::Page, cx)));
    }
    let row = h_flex().id("load-earlier").w_full().justify_center().gap_2().pt_4().pb_2().text_sm().text_color(theme.muted_foreground);
    match history {
        History::Idle | History::Loading => row
            .child(crate::ui::SpinningIcon::new(
                "load-earlier-spinner",
                Icon::new(Lucide::LoaderCircle).small(),
                std::time::Duration::from_millis(800),
            ))
            .child("Loading earlier turns…")
            .into_any_element(),
        History::Failed(message) => {
            let weak = view.downgrade();
            row.child(Icon::new(Lucide::TriangleAlert).small().text_color(theme.warning))
                .child(div().min_w_0().truncate().child(SharedString::from(format!("Couldn’t load earlier turns. {message}"))))
                .child(Button::new("load-earlier-retry").ghost().xsmall().label("Try again").on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.history = History::Idle;
                        this.load_earlier(Reach::Page, cx);
                    });
                }))
                .into_any_element()
        }
    }
}
