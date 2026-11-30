//! A git action's progress on the ship pill: the step, the seconds it has
//! run and the last line git printed, then a check (or what went wrong).
//!
//! The engine records progress per thread ([`GitCommand::Progress`]); this
//! reads it a few times a second while an action runs and not at all
//! otherwise. One entity per thread, so only the pill redraws.

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::{AppEvent, AppState};

/// How often a running action is read.
const POLL: Duration = Duration::from_millis(300);
/// How long the result stays on the pill.
const SHOW_DONE: Duration = Duration::from_secs(3);
const SHOW_FAILED: Duration = Duration::from_secs(8);

#[derive(Default)]
struct Registry(HashMap<ThreadId, Entity<GitActivity>>);

impl Global for Registry {}

pub struct GitActivity {
    app: Entity<AppState>,
    thread: ThreadId,
    progress: Option<GitProgress>,
    _poll: Option<Task<()>>,
}

/// The thread's activity, when it has one to show.
pub fn get(thread: ThreadId, cx: &App) -> Option<Entity<GitActivity>> {
    cx.try_global::<Registry>()?.0.get(&thread).filter(|a| a.read(cx).progress.is_some()).cloned()
}

/// Starts showing the git action just sent for `thread`.
pub fn track(app: &Entity<AppState>, thread: ThreadId, cx: &mut App) {
    let existing = cx.try_global::<Registry>().and_then(|r| r.0.get(&thread)).cloned();
    let entity = existing.unwrap_or_else(|| {
        let entity = cx.new(|_| GitActivity { app: app.clone(), thread, progress: None, _poll: None });
        cx.default_global::<Registry>().0.insert(thread, entity.clone());
        entity
    });
    entity.update(cx, |activity, cx| activity.poll(cx));
}

impl GitActivity {
    fn poll(&mut self, cx: &mut Context<Self>) {
        let (app, thread) = (self.app.clone(), self.thread);
        self._poll = Some(cx.spawn(async move |this, cx| {
            let mut shown = false;
            loop {
                let task = cx.update(|cx| app.update(cx, |app, cx| app.call(Command::Git(GitCommand::Progress { thread }), cx)));
                let progress = match task.await {
                    Ok(Reply::Git(GitReply::Progress(p))) => p,
                    _ => None,
                };
                let finished = progress.as_ref().is_some_and(|p| !p.running());
                let first = !shown && progress.is_some();
                shown |= progress.is_some();
                let Ok(()) = this.update(cx, |this, cx| {
                    this.progress = progress;
                    cx.notify();
                }) else {
                    return;
                };
                if first {
                    // The pill switches to the progress.
                    let _ = cx.update(|cx| cx.refresh_windows());
                }
                if finished || !shown {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
            // The branch, ahead/behind and pull request may have changed.
            let _ = cx.update(|cx| app.update(cx, |_, cx| cx.emit(AppEvent::Workspace(thread))));
            let failed = this.read_with(cx, |this, _| this.progress.as_ref().is_some_and(|p| p.error.is_some())).unwrap_or(false);
            cx.background_executor().timer(if failed { SHOW_FAILED } else { SHOW_DONE }).await;
            let _ = this.update(cx, |this, cx| {
                this.progress = None;
                cx.notify();
            });
            let _ = cx.update(|cx| cx.refresh_windows());
        }));
    }
}

/// "Pushing · 4 s".
pub fn summary(progress: &GitProgress, now_ms: u64) -> String {
    let end = if progress.running() { now_ms } else { progress.finished_ms };
    let secs = end.saturating_sub(progress.started_ms) / 1000;
    let noun = match progress.step {
        GitStep::Branch => "Switch",
        GitStep::Commit => "Commit",
        GitStep::Pull => "Pull",
        GitStep::Push => "Push",
        GitStep::PullRequest => "Pull request",
        GitStep::Init => "Init",
    };
    match (&progress.error, progress.running()) {
        (Some(_), _) => format!("{noun} failed"),
        (None, true) => format!("{} · {secs} s", progress.step.label()),
        (None, false) => match progress.step {
            GitStep::Branch => "Switched".into(),
            GitStep::Commit => "Committed".into(),
            GitStep::Pull => "Pulled".into(),
            GitStep::Push => "Pushed".into(),
            GitStep::PullRequest => "Pull request opened".into(),
            GitStep::Init => "Repository created".into(),
        },
    }
}

impl Render for GitActivity {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(p) = &self.progress else { return h_flex().id(("git-activity", self.thread.0)) };
        let theme = cx.theme();
        let glyph = match (&p.error, p.running()) {
            (Some(_), _) => Icon::new(IconName::CircleX).xsmall().text_color(theme.danger).into_any_element(),
            (None, true) => super::glyph::spinner(("git-activity-spin", self.thread.0), theme.muted_foreground),
            (None, false) => Icon::new(IconName::Check).xsmall().text_color(theme.success).into_any_element(),
        };
        let line = p.error.clone().map(|e| e.lines().last().unwrap_or_default().to_owned()).unwrap_or_else(|| p.line.clone());
        let tip = p.error.clone().unwrap_or_else(|| p.line.clone());
        h_flex()
            .id(("git-activity", self.thread.0))
            .gap_1p5()
            .text_xs()
            .child(h_flex().size_4().flex_none().justify_center().child(glyph))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(summary(p, now_ms())))
            .when(!line.is_empty(), |el| {
                el.child(
                    div()
                        .max_w(rems(16.))
                        .truncate()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(if p.error.is_some() { theme.danger } else { theme.muted_foreground })
                        .child(line),
                )
            })
            .when(!tip.is_empty(), |el| el.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::summary;
    use orbit_proto::*;

    #[test]
    fn the_summary_names_the_step_then_how_it_ended() {
        let mut p = GitProgress { step: GitStep::Push, started_ms: 1_000, ..Default::default() };
        assert_eq!(summary(&p, 5_500), "Pushing · 4 s");
        p.finished_ms = 7_000;
        assert_eq!(summary(&p, 9_000), "Pushed");
        p.error = Some("rejected".into());
        assert_eq!(summary(&p, 9_000), "Push failed");
        p.step = GitStep::Commit;
        p.error = None;
        assert_eq!(summary(&p, 9_000), "Committed");
    }
}
