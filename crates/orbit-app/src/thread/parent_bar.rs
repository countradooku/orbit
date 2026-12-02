//! The bar over a child thread (a team worker, a fork): what it is, how it
//! is doing, and the way back to the thread it came from.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{ThreadView, ThreadViewEvent};
use crate::assets::Lucide;

/// What a child thread is to its parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    /// A worker a team's lead started.
    Worker,
    /// A copy of the parent up to a point.
    Fork,
}

/// The bar's words: `Opus 5.5 worker of “Plan the release”: Running`.
pub fn line(relation: Relation, model: &str, parent: &str, status: &str) -> String {
    let what = match relation {
        Relation::Worker => format!("{model} worker"),
        Relation::Fork => "Fork".to_owned(),
    };
    format!("{what} of “{parent}”: {status}")
}

impl ThreadView {
    /// The bar, for a thread that has a parent (side chats have their own
    /// panel and none).
    pub(super) fn parent_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.app.read(cx).state();
        let thread = state.threads.get(&self.id)?;
        let parent_id = thread.parent.filter(|_| !thread.side)?;
        let parent = state.threads.get(&parent_id);
        let parent_title = parent.map(super::display_title).unwrap_or("a thread that was deleted").to_owned();
        let parent_id = parent.map(|p| p.id);
        let worker = state.teams.values().any(|t| t.workers.iter().any(|w| w.thread == Some(self.id)));
        let relation = if worker { Relation::Worker } else { Relation::Fork };
        let model = crate::ui::model_label(&thread.config, &state.providers);
        let model = model.rsplit(" · ").next().unwrap_or(&model).to_owned();
        let status = state.live_status(thread).label();
        let text = line(relation, &model, &parent_title, status);
        let theme = cx.theme().clone();
        Some(
            h_flex()
                .flex_none()
                .w_full()
                .px_4()
                .py_1()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.muted.opacity(0.35))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(if worker { Lucide::Bot } else { Lucide::GitFork }).xsmall())
                .child(div().flex_1().min_w_0().truncate().child(text))
                .when_some(parent_id, |el, id| {
                    el.child(
                        Button::new("open-parent")
                            .ghost()
                            .xsmall()
                            .icon(Lucide::ArrowLeft)
                            .label("Open parent")
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ThreadViewEvent::Open(id)))),
                    )
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Relation, line};

    #[test]
    fn the_bar_names_the_child_and_its_parent() {
        assert_eq!(line(Relation::Worker, "Opus 5.5", "Plan the release", "Running"), "Opus 5.5 worker of “Plan the release”: Running");
        assert_eq!(line(Relation::Fork, "Opus 5.5", "Fix the build", "Idle"), "Fork of “Fix the build”: Idle");
    }
}
