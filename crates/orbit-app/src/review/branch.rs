//! The "branch changed" banner: the thread began on one branch and its
//! checkout is now on another (someone switched it in a terminal, or the
//! agent did), so its next changes land somewhere the user didn't expect.
//! It offers to switch back, or to stay and make the new branch the
//! thread's.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;

/// The thread's branch and where its checkout is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchChange {
    pub expected: String,
    /// `None`: HEAD is detached.
    pub actual: Option<String>,
}

/// The change between the branch a thread is on and its checkout's live
/// status, if there is one to point out.
pub fn branch_change(thread: &Thread, live: Option<&GitSummary>) -> Option<BranchChange> {
    let expected = thread.workspace.branch.clone()?;
    let live = live.filter(|s| s.repo)?;
    if live.branch.as_deref() == Some(expected.as_str()) {
        return None;
    }
    // A detached HEAD in the middle of a rebase or bisect has no branch but
    // still shows its commit; say so as well.
    Some(BranchChange { expected, actual: live.branch.clone() })
}

/// The checkout's live status: the thread's own root, else its project's.
fn live_status<'a>(app: &'a AppState, thread: &Thread) -> Option<&'a GitSummary> {
    let state = app.state();
    state.git.get(&WorkspaceRoot::Thread(thread.id)).or_else(|| {
        thread.workspace.worktree.is_none().then_some(())?;
        state.git.get(&WorkspaceRoot::Project(thread.project?))
    })
}

/// The branch the thread's checkout is on now, else the one it records.
pub fn current_branch(app: &AppState, thread: ThreadId) -> Option<String> {
    let record = app.state().threads.get(&thread)?;
    live_status(app, record).filter(|s| s.repo).and_then(|s| s.branch.clone()).or_else(|| record.workspace.branch.clone())
}

/// The banner for `thread`, when its branch changed.
pub fn banner(app: &Entity<AppState>, thread: ThreadId, cx: &App) -> Option<AnyElement> {
    let state = app.read(cx);
    let record = state.state().threads.get(&thread)?;
    let change = branch_change(record, live_status(state, record))?;
    let theme = cx.theme();
    let color = theme.warning;
    let (title, detail) = match &change.actual {
        Some(actual) => (
            format!("The branch changed to {actual}"),
            format!("This thread began on {}. Its next changes land on {actual}.", change.expected),
        ),
        None => (
            format!("The checkout left {}", change.expected),
            "HEAD is detached, so new commits belong to no branch.".to_owned(),
        ),
    };
    let restore = {
        let (app, branch) = (app.clone(), change.expected.clone());
        Button::new(("restore-branch", thread.0))
            .small()
            .outline()
            .icon(Lucide::GitBranch)
            .label("Switch back")
            .tooltip(format!("Check out {} again", change.expected))
            .on_click(move |_, window, cx| switch(&app, thread, branch.clone(), window, cx))
    };
    let keep = change.actual.clone().map(|actual| {
        let app = app.clone();
        Button::new(("keep-branch", thread.0))
            .small()
            .ghost()
            .label("Keep new branch")
            .tooltip(format!("Make {actual} this thread’s branch"))
            .on_click(move |_, window, cx| switch(&app, thread, actual.clone(), window, cx))
    });
    Some(
        h_flex()
            .id(("branch-banner", thread.0))
            .mb_2()
            .px_3()
            .py_2()
            .gap_3()
            .items_start()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(color.opacity(0.45))
            .bg(color.opacity(0.07))
            .child(div().pt_0p5().child(Icon::new(Lucide::GitBranch).small().text_color(color)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).line_clamp(2).child(title))
                    .child(div().text_xs().text_color(theme.muted_foreground).line_clamp(3).child(detail)),
            )
            .child(h_flex().gap_1().children(keep).child(restore))
            .into_any_element(),
    )
}

/// Switches the thread's checkout to `branch` (which also makes it the
/// thread's branch), saying so if git refuses.
fn switch(app: &Entity<AppState>, thread: ThreadId, branch: String, window: &mut Window, cx: &mut App) {
    let command = Command::Git(GitCommand::Switch { thread, branch, create: false, from: None });
    let task = app.update(cx, |app, cx| app.call(command, cx));
    window
        .spawn(cx, async move |cx| {
            if let Err(message) = task.await {
                let _ = cx.update(|window, cx| {
                    window.push_notification(Notification::error(message).title("Couldn’t switch the branch"), cx)
                });
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::{BranchChange, branch_change};
    use orbit_proto::*;

    fn on(branch: Option<&str>) -> GitSummary {
        GitSummary { repo: true, branch: branch.map(str::to_owned), ..Default::default() }
    }

    #[test]
    fn a_branch_change_is_found_against_the_live_status() {
        let mut thread = Thread::default();
        assert_eq!(branch_change(&thread, Some(&on(Some("main")))), None, "a thread with no branch has nothing to compare");
        thread.workspace.branch = Some("orbit/stream".into());
        assert_eq!(branch_change(&thread, None), None, "no live status yet");
        assert_eq!(branch_change(&thread, Some(&on(Some("orbit/stream")))), None);
        assert_eq!(
            branch_change(&thread, Some(&on(Some("main")))),
            Some(BranchChange { expected: "orbit/stream".into(), actual: Some("main".into()) })
        );
        assert_eq!(branch_change(&thread, Some(&on(None))).and_then(|c| c.actual), None, "detached");
        let not_git = GitSummary::default();
        assert_eq!(branch_change(&thread, Some(&not_git)), None);
    }
}
