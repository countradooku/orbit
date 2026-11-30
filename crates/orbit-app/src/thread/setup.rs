//! "Setting up worktree…": the card at the end of the timeline while a
//! thread waits for its worktree, in place of the working line.
//!
//! * **Creating** the worktree (or making a missing one again): a spinner,
//!   the base it starts from, and **Work locally** to use the project's
//!   checkout instead.
//! * **Running setup**: the script's elapsed time, **Show output** (the
//!   Worktree setup tab in the dock, which opens by itself when setup
//!   starts) and **Skip setup**, which lets queued messages go now.
//!
//! The setup's exit code shows on its tab and, when it failed, as a notice
//! in the timeline.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::state::ClientState;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;
use crate::format;

/// What the thread waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// `git worktree add` (and copying shared files) is running.
    Creating { again: bool },
    /// The setup script runs, since `started_ms`.
    Setup { started_ms: u64 },
}

/// The phase a starting project thread is in; `None` when it doesn't wait
/// for a worktree.
pub(crate) fn phase(thread: &Thread, state: &ClientState) -> Option<Phase> {
    if thread.status != ThreadStatus::Starting || thread.project.is_none() {
        return None;
    }
    let setup = state.runs.get(&(thread.id, SETUP_TARGET.to_owned())).filter(|r| r.status.is_running());
    match (setup, &thread.workspace.worktree) {
        (Some(run), Some(_)) => Some(Phase::Setup { started_ms: run.started_ms }),
        (_, worktree) => Some(Phase::Creating { again: worktree.is_some() }),
    }
}

/// Whether the timeline's last row is this card.
pub(crate) fn shows(view: &ThreadView, cx: &App) -> bool {
    let state = view.app.read(cx).state();
    state.threads.get(&view.id).is_some_and(|t| phase(t, state).is_some())
}

pub(crate) fn card(view: &Entity<ThreadView>, cx: &mut App) -> AnyElement {
    let this = view.read(cx);
    let (id, app) = (this.id, this.app.clone());
    let state = app.read(cx).state();
    let Some(thread) = state.threads.get(&id) else { return div().into_any_element() };
    let Some(phase) = phase(thread, state) else { return div().into_any_element() };
    let base = thread
        .project
        .and_then(|p| state.projects.iter().find(|x| x.id == p))
        .and_then(|p| p.base_branch.clone());
    let queued = thread.queued;
    let theme = cx.theme().clone();
    let (title, detail): (&str, String) = match &phase {
        Phase::Creating { again: false } => (
            "Creating worktree…",
            match base {
                Some(base) => format!("A branch and folder of its own, from {base}."),
                None => "A branch and folder of its own.".to_owned(),
            },
        ),
        Phase::Creating { again: true } => ("Preparing worktree…", "Making its folder on the thread’s branch.".to_owned()),
        Phase::Setup { started_ms } => (
            "Setting up worktree…",
            format!("The project’s setup script, {} so far.", format::duration(now_ms().saturating_sub(*started_ms) / 1000 * 1000)),
        ),
    };
    let waiting = match queued {
        0 => None,
        1 => Some("Your message is sent once it’s ready.".to_owned()),
        n => Some(format!("Your {n} messages are sent once it’s ready.")),
    };
    let weak = view.downgrade();
    let actions = match phase {
        Phase::Creating { again } => h_flex().when(!again, |el| {
            let app = app.clone();
            el.child(
                Button::new("setup-work-locally")
                    .ghost()
                    .small()
                    .icon(IconName::Folder)
                    .label("Work locally")
                    .tooltip("Use the project’s own folder instead of a worktree")
                    .on_click(move |_, window, cx| {
                        let command = Command::Workspace(WorkspaceCommand::WorkLocally { thread: id });
                        app.update(cx, |app, cx| app.run(command, window, cx));
                    }),
            )
        }),
        Phase::Setup { .. } => {
            let app = app.clone();
            h_flex()
                .gap_1()
                .child(Button::new("setup-show-output").ghost().small().icon(Lucide::Terminal).label("Show output").on_click(
                    move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.panels.dock.update(cx, |dock, cx| dock.reveal(SETUP_TARGET, cx));
                        });
                    },
                ))
                .child(
                    Button::new("setup-skip")
                        .ghost()
                        .small()
                        .label("Skip setup")
                        .tooltip("Stop the setup script and let the agent start now")
                        .on_click(move |_, window, cx| {
                            let command = Command::Workspace(WorkspaceCommand::Stop { thread: id, target: SETUP_TARGET.into() });
                            app.update(cx, |app, cx| app.run(command, window, cx));
                        }),
                )
        }
    };
    h_flex()
        .id("setup-card")
        .mt_3()
        .px_3()
        .py_2p5()
        .gap_3()
        .items_center()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.group_box)
        .child(Spinner::new().small().color(theme.muted_foreground))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_xs().text_color(theme.muted_foreground).child(detail))
                .children(waiting.map(|w| div().text_xs().text_color(theme.muted_foreground).child(w))),
        )
        .child(actions)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` attribute would shadow the built-in one.
    use super::{Phase, phase};
    use orbit_net::state::ClientState;
    use orbit_proto::{ProjectId, SETUP_TARGET, TargetRun, TargetStatus, Thread, ThreadId, ThreadStatus};

    #[test]
    fn the_card_follows_what_the_thread_waits_for() {
        let mut state = ClientState::default();
        let mut thread = Thread { id: ThreadId(1), project: Some(ProjectId(1)), status: ThreadStatus::Starting, ..Default::default() };
        assert_eq!(phase(&thread, &state), Some(Phase::Creating { again: false }));
        thread.workspace.worktree = Some("/w".into());
        assert_eq!(phase(&thread, &state), Some(Phase::Creating { again: true }));
        let run = TargetRun {
            thread: thread.id,
            target: SETUP_TARGET.into(),
            term: None,
            status: TargetStatus::Running,
            url: None,
            started_ms: 5,
            ended_ms: None,
        };
        state.runs.insert((thread.id, SETUP_TARGET.into()), run);
        assert_eq!(phase(&thread, &state), Some(Phase::Setup { started_ms: 5 }));
        thread.status = ThreadStatus::Idle;
        assert_eq!(phase(&thread, &state), None, "an idle thread shows no card");
        thread.status = ThreadStatus::Starting;
        thread.project = None;
        assert_eq!(phase(&thread, &state), None, "a scratch thread has no worktree");
    }
}
