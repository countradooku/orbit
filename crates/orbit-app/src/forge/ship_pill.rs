//! The ship pill: one control from an edit to a merge.
//!
//! It shows where a thread's work stands (uncommitted → committed → pushed →
//! pull request open → checks → mergeable or merged) and offers the next
//! step as its click. The pill is presentational: it takes a [`ShipState`]
//! (from `ForgeCommand::Ship`, see [`fetch`]) and reports the
//! [`ShipAction`] clicked; [`perform`] runs the forge-side actions and the
//! git actions that need no dialog (pull, sync, publish, init), and the
//! mounting view handles commit, push and creating the pull request with
//! its own dialogs.
//!
//! With [`ShipPill::git`] the pill also offers every git action in a menu,
//! and while one runs it shows the step, the seconds and git's last line
//! (see [`super::activity`]), then a check.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _, DropdownButton};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::glyph;
use crate::app_state::AppState;
use crate::assets::Lucide;

/// The next step the pill offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShipAction {
    /// Commit the changes (the review's commit dialog).
    Commit,
    /// Push the branch.
    Push,
    /// Open a pull request (the review's create dialog).
    CreatePullRequest,
    /// Send the failing checks to the thread's agent.
    FixChecks,
    /// Merge (after a confirmation).
    Merge,
    /// Show the pull request.
    View,
    /// Fast-forward from the upstream.
    Pull,
    /// Pull (rebasing local commits), then push.
    Sync,
    /// Push a branch the remote doesn't have yet.
    Publish,
    /// Make the project folder a git repository.
    Init,
    /// Create a repository on a host for a checkout with no remote.
    PublishRepo,
    /// The git actions of each repository in a workspace holding several.
    Repositories,
}

impl ShipAction {
    pub fn label(self, forge: Option<ForgeKind>) -> String {
        match self {
            ShipAction::Commit => "Commit…".into(),
            ShipAction::Push => "Push".into(),
            ShipAction::CreatePullRequest => match forge {
                Some(ForgeKind::GitLab) => "Create merge request…".into(),
                _ => "Create pull request…".into(),
            },
            ShipAction::FixChecks => "Fix checks".into(),
            ShipAction::Merge => "Merge…".into(),
            ShipAction::View => "View".into(),
            ShipAction::Pull => "Pull".into(),
            ShipAction::Sync => "Sync".into(),
            ShipAction::Publish => "Publish branch".into(),
            ShipAction::Init => "Create repository".into(),
            ShipAction::PublishRepo => "Publish repository…".into(),
            ShipAction::Repositories => "Other repositories…".into(),
        }
    }
}

/// What clicking the pill does in `state`, if anything.
pub fn next_action(state: &ShipState) -> Option<ShipAction> {
    match state.stage {
        ShipStage::NoRepo | ShipStage::Clean => None,
        ShipStage::Uncommitted => Some(ShipAction::Commit),
        ShipStage::Committed => Some(ShipAction::Push),
        // Without a host there is nothing to open a pull request on.
        ShipStage::Pushed if state.forge.is_some() && state.note.is_none() => Some(ShipAction::CreatePullRequest),
        ShipStage::Pushed => None,
        ShipStage::ChecksFailed => Some(ShipAction::FixChecks),
        ShipStage::Mergeable if !state.auto_merge => Some(ShipAction::Merge),
        ShipStage::ChecksRunning | ShipStage::Blocked | ShipStage::Mergeable | ShipStage::Merged | ShipStage::Closed => {
            Some(ShipAction::View)
        }
    }
}

/// Reads a thread's ship state. `refresh` after the user acted (commit,
/// push) or when the window regains focus.
pub fn fetch(app: &Entity<AppState>, thread: ThreadId, refresh: bool, cx: &mut App) -> Task<Result<ShipState, String>> {
    let task = app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::Ship { thread, refresh }), cx));
    cx.background_spawn(async move {
        match task.await? {
            Reply::Forge(ForgeReply::Ship(state)) => Ok(*state),
            _ => Err("Unexpected reply.".into()),
        }
    })
}

/// Runs the forge-side actions for `thread` (fix checks, merge, view) and
/// returns `false` for the git-side ones the caller handles.
pub fn perform(app: &Entity<AppState>, thread: ThreadId, state: &ShipState, action: ShipAction, window: &mut Window, cx: &mut App) -> bool {
    let git = match action {
        ShipAction::Pull => Some(GitCommand::Pull { thread }),
        ShipAction::Sync => Some(GitCommand::Sync { thread, expected: state.branch.clone() }),
        ShipAction::Publish => Some(GitCommand::Publish { thread, expected: state.branch.clone() }),
        ShipAction::Init => {
            let project = app.read(cx).state().threads.get(&thread).and_then(|t| t.project);
            project.map(|project| GitCommand::Init { project })
        }
        _ => None,
    };
    if let Some(command) = git {
        run_git(app, thread, command, window, cx);
        return true;
    }
    match action {
        ShipAction::PublishRepo => {
            super::repo_actions::publish_repository(app.clone(), thread, window, cx);
            return true;
        }
        ShipAction::Repositories => {
            super::repo_actions::other_repositories(app.clone(), thread, window, cx);
            return true;
        }
        _ => {}
    }
    // Pushing the default branch skips review: ask first.
    if action == ShipAction::Push && state.on_default {
        let app = app.clone();
        let branch = state.branch.clone().unwrap_or_else(|| "the default branch".into());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let app = app.clone();
            alert
                .title(format!("Push to {branch}?"))
                .description(format!(
                    "{branch} is the project’s default branch: the commits land there without a pull request. To have them reviewed, commit them on a new branch instead."
                ))
                .show_cancel(true)
                .ok_text(format!("Push to {branch}"))
                .on_ok(move |_, window, cx| {
                    let notify = app.clone();
                    let after: crate::review::AfterGit = std::rc::Rc::new(move |_, cx| {
                        notify.update(cx, |_, cx| cx.emit(crate::app_state::AppEvent::Workspace(thread)));
                    });
                    crate::review::push(app.clone(), thread, after, window, cx);
                    true
                })
        });
        return true;
    }
    let Some(pr) = state.pr.clone() else { return false };
    let Some(project) = app.read(cx).state().threads.get(&thread).and_then(|t| t.project) else { return false };
    match action {
        ShipAction::FixChecks => {
            let config = app.read(cx).state().threads.get(&thread).map(|t| t.config.clone()).unwrap_or_default();
            let command = ForgeCommand::FixChecks { project, number: pr.number, thread: Some(thread), config };
            app.update(cx, |app, cx| app.run(Command::Forge(command), window, cx));
            true
        }
        ShipAction::Merge => {
            let app = app.clone();
            let sigil = state.forge.map(|f| f.review_sigil()).unwrap_or("#");
            window.open_alert_dialog(cx, move |alert, _, _| {
                let app = app.clone();
                let number = pr.number;
                alert
                    .title(format!("Merge {sigil}{number}?"))
                    .description(format!("“{}” goes into {} and the {} branch is deleted afterwards.", pr.title, pr.base, pr.head))
                    .show_cancel(true)
                    .ok_text("Merge")
                    .on_ok(move |_, window, cx| {
                        let command = ForgeCommand::Merge {
                            project,
                            number,
                            method: MergeMethod::Squash,
                            auto: false,
                            delete_branch: true,
                            head_sha: String::new(),
                        };
                        app.update(cx, |app, cx| app.run(Command::Forge(command), window, cx));
                        true
                    })
            });
            true
        }
        ShipAction::View => {
            cx.open_url(&pr.url);
            true
        }
        _ => false,
    }
}

/// Sends a git action and shows its progress on the pill; failures are
/// on the pill too, and in a notification with the whole message.
pub(super) fn run_git(app: &Entity<AppState>, thread: ThreadId, command: GitCommand, window: &mut Window, cx: &mut App) {
    let title = match &command {
        GitCommand::Pull { .. } => "Couldn’t pull",
        GitCommand::Sync { .. } => "Couldn’t sync",
        GitCommand::Publish { .. } => "Couldn’t publish the branch",
        GitCommand::Init { .. } => "Couldn’t create the repository",
        _ => "Couldn’t run git",
    };
    // A push refused for an unapproved hook offers to review it.
    super::repo_actions::run_or_review_hooks(app, thread, command, title, window, cx);
}

/// The git actions the pill's menu offers in `state`, with whether each
/// can run now.
pub fn menu_actions(state: &ShipState) -> Vec<(ShipAction, bool)> {
    if state.stage == ShipStage::NoRepo {
        return vec![(ShipAction::Init, true)];
    }
    let pushed = matches!(
        state.stage,
        ShipStage::Pushed | ShipStage::ChecksRunning | ShipStage::ChecksFailed | ShipStage::Blocked | ShipStage::Mergeable
    ) || state.pr.is_some();
    let can_pr = state.forge.is_some() && state.note.is_none() && state.pr.as_ref().is_none_or(|p| !p.state.is_open()) && !state.on_default;
    [
        (ShipAction::Commit, state.files > 0),
        (ShipAction::Push, state.ahead > 0),
        (ShipAction::Pull, state.behind > 0 || pushed),
        (ShipAction::Sync, pushed),
        (ShipAction::Publish, !pushed && state.branch.is_some()),
        (ShipAction::CreatePullRequest, can_pr),
        (ShipAction::PublishRepo, !state.has_remote && !state.detached),
        (ShipAction::Repositories, true),
    ]
    .into_iter()
    .map(|(action, enabled)| (action, enabled && disabled_reason(state, action).is_none()))
    .collect()
}

/// Why `action` can't run in `state`, for the hint beside a disabled menu
/// item; `None` when nothing stands in its way.
pub fn disabled_reason(state: &ShipState, action: ShipAction) -> Option<String> {
    use ShipAction::*;
    let remote_needed = matches!(action, Push | Pull | Sync | Publish | CreatePullRequest);
    let noun = state.forge.map(|f| f.review_noun()).unwrap_or("pull request");
    Some(match action {
        Commit if state.files == 0 => "No changes to commit".into(),
        _ if remote_needed && state.detached => "HEAD is detached: check out a branch first".into(),
        _ if remote_needed && !state.has_remote => "No remote: add one to share this branch".into(),
        Push if state.ahead == 0 => "Nothing to push".into(),
        Push if state.upstream && state.behind > 0 => format!(
            "The branch has diverged from its upstream ({} behind): sync to rebase first",
            state.behind
        ),
        PublishRepo if state.has_remote => "Already has a remote".into(),
        Pull | Sync if !state.upstream && state.pr.is_none() => "Not on the remote yet: publish the branch first".into(),
        Publish if state.upstream => "Already on the remote".into(),
        CreatePullRequest if state.on_default => format!("Can’t open a {noun} from the default branch"),
        CreatePullRequest if state.pr.as_ref().is_some_and(|p| p.state.is_open()) => format!("A {noun} is already open"),
        CreatePullRequest if state.forge.is_none() || state.note.is_some() => {
            state.note.clone().unwrap_or_else(|| "The remote isn’t on a host Orbit knows".into())
        }
        _ => return None,
    })
}

type OnAction = Rc<dyn Fn(ShipAction, &mut Window, &mut App)>;

/// One control showing where the work stands, whose click is the next step.
#[derive(IntoElement)]
pub struct ShipPill {
    id: ElementId,
    state: ShipState,
    loading: bool,
    on_action: Option<OnAction>,
    /// The thread, for the git menu and its progress.
    thread: Option<ThreadId>,
}

impl ShipPill {
    pub fn new(id: impl Into<ElementId>, state: ShipState) -> Self {
        Self { id: id.into(), state, loading: false, on_action: None, thread: None }
    }

    /// Offers every git action in a menu beside the next step, and shows a
    /// running action's progress in the pill.
    pub fn git(mut self, thread: ThreadId) -> Self {
        self.thread = Some(thread);
        self
    }

    /// Shows a spinner while the next step runs.
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn on_action(mut self, handler: impl Fn(ShipAction, &mut Window, &mut App) + 'static) -> Self {
        self.on_action = Some(Rc::new(handler));
        self
    }
}

/// The pill's status text: what is true now.
pub fn status_text(state: &ShipState) -> String {
    let sigil = state.forge.map(|f| f.review_sigil()).unwrap_or("#");
    let pr = state.pr.as_ref().map(|p| format!("{sigil}{}", p.number)).unwrap_or_default();
    let plural = |n: u32, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    match state.stage {
        ShipStage::NoRepo => String::new(),
        ShipStage::Clean => "No changes".into(),
        ShipStage::Uncommitted => plural(state.files, "file", "files"),
        ShipStage::Committed => format!("{} to push", plural(state.ahead, "commit", "commits")),
        ShipStage::Pushed => "Pushed".into(),
        ShipStage::ChecksRunning => {
            let c = state.pr.as_ref().map(|p| p.checks).unwrap_or_default();
            format!("{pr} · checks {}/{}", c.passed + c.failed + c.other, c.total())
        }
        ShipStage::ChecksFailed => {
            let failed = state.pr.as_ref().map(|p| u32::from(p.checks.failed)).unwrap_or(1);
            format!("{pr} · {} failing", failed)
        }
        ShipStage::Blocked => {
            let why = match state.pr.as_ref().map(|p| (p.state, p.review)) {
                Some((PrState::Draft, _)) => "draft".to_owned(),
                Some((_, ReviewDecision::ChangesRequested)) => "changes requested".to_owned(),
                Some((_, ReviewDecision::ReviewRequired)) => "review required".to_owned(),
                _ => state.mergeable.label().to_lowercase(),
            };
            format!("{pr} · {why}")
        }
        ShipStage::Mergeable if state.auto_merge => format!("{pr} · auto-merge on"),
        ShipStage::Mergeable => format!("{pr} · ready"),
        ShipStage::Merged => format!("{pr} merged"),
        ShipStage::Closed => format!("{pr} closed"),
    }
}

impl RenderOnce for ShipPill {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state;
        // A git action runs (or just ended): the pill shows it.
        if let Some(activity) = self.thread.and_then(|t| super::activity::get(t, cx)) {
            return h_flex()
                .id(self.id)
                .h_6()
                .px_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(activity)
                .into_any_element();
        }
        if state.stage == ShipStage::NoRepo {
            // A project folder without git can become a repository.
            return match (self.thread, self.on_action.clone()) {
                (Some(_), Some(handler)) => Button::new(self.id)
                    .small()
                    .ghost()
                    .icon(Lucide::GitBranch)
                    .label("Create repository")
                    .tooltip("Run git init in the project folder and commit what is there")
                    .on_click(move |_, window, cx| handler(ShipAction::Init, window, cx))
                    .into_any_element(),
                _ => div().into_any_element(),
            };
        }
        let action = next_action(&state);
        let glyph_id = ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "glyph".into());
        let glyph: AnyElement = match state.stage {
            ShipStage::Clean => Icon::new(IconName::Check).xsmall().text_color(theme.muted_foreground).into_any_element(),
            ShipStage::Uncommitted => Icon::new(Lucide::GitCommitHorizontal).xsmall().text_color(theme.warning).into_any_element(),
            ShipStage::Committed => Icon::new(IconName::ArrowUp).xsmall().text_color(theme.info).into_any_element(),
            ShipStage::Pushed => Icon::new(Lucide::GitBranch).xsmall().text_color(theme.muted_foreground).into_any_element(),
            ShipStage::ChecksRunning => glyph::spinner(glyph_id, theme.warning),
            ShipStage::ChecksFailed => Icon::new(IconName::CircleX).xsmall().text_color(theme.danger).into_any_element(),
            ShipStage::Blocked => Icon::new(Lucide::GitPullRequest).xsmall().text_color(theme.warning).into_any_element(),
            ShipStage::Mergeable => Icon::new(Lucide::GitPullRequest).xsmall().text_color(theme.success).into_any_element(),
            ShipStage::Merged => Icon::new(Lucide::GitMerge).xsmall().text_color(theme.magenta).into_any_element(),
            ShipStage::Closed | ShipStage::NoRepo => Icon::new(IconName::CircleX).xsmall().text_color(theme.muted_foreground).into_any_element(),
        };
        let counts = (state.stage == ShipStage::Uncommitted && state.additions + state.deletions > 0).then(|| {
            h_flex()
                .gap_1()
                .child(div().text_color(theme.success).child(format!("+{}", state.additions)))
                .child(div().text_color(theme.danger).child(format!("−{}", state.deletions)))
        });
        let tooltip = match (action, &state.note) {
            (_, Some(note)) if state.stage == ShipStage::Pushed => note.clone(),
            (Some(a), _) => format!("Next: {}", a.label(state.forge).trim_end_matches('…')),
            (None, _) => status_text(&state),
        };
        let on_action = self.on_action.clone();
        let menu_id = ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "menu".into());
        let main = Button::new(self.id)
            .small()
            .outline()
            .loading(self.loading)
            .disabled(action.is_none() || on_action.is_none())
            .tooltip(tooltip)
            .child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .child(h_flex().size_4().flex_none().justify_center().child(glyph))
                    .children(counts)
                    .when(state.stage == ShipStage::Uncommitted && state.additions + state.deletions > 0, |el| {
                        el.child(div().text_color(theme.muted_foreground).child("·"))
                    })
                    .child(status_text(&state))
                    .when_some(action, |el, a| {
                        el.child(div().h_3().w(px(1.)).bg(theme.border)).child(
                            div().font_weight(FontWeight::MEDIUM).child(a.label(state.forge)),
                        )
                    }),
            )
            .when_some(action.zip(on_action.clone()), |button, (a, handler)| {
                button.on_click(move |_, window, cx| handler(a, window, cx))
            });
        match (self.thread, on_action) {
            (Some(_), Some(handler)) => {
                let actions = menu_actions(&state);
                let forge = state.forge;
                let hint_state = state.clone();
                DropdownButton::new(menu_id)
                    .button(main)
                    .small()
                    .outline()
                    .menu_accessibility_label("Git actions")
                    .dropdown_menu(move |mut menu, _, _| {
                        menu = menu.min_w(px(220.));
                        for (a, enabled) in &actions {
                            let (a, handler) = (*a, handler.clone());
                            if matches!(a, ShipAction::CreatePullRequest | ShipAction::Repositories) {
                                menu = menu.separator();
                            }
                            // A disabled item says why (behind, no remote, detached).
                            let hint = (!enabled).then(|| disabled_reason(&hint_state, a)).flatten();
                            let item = match hint {
                                Some(hint) => {
                                    let label = a.label(forge);
                                    PopupMenuItem::element(move |_, cx| {
                                        let theme = cx.theme();
                                        v_flex()
                                            .min_w_0()
                                            .child(label.clone())
                                            .child(div().text_xs().text_color(theme.muted_foreground).child(hint.clone()))
                                    })
                                }
                                None => PopupMenuItem::new(a.label(forge)),
                            };
                            menu = menu.item(item.icon(action_icon(a)).disabled(!enabled).on_click(move |_, window, cx| handler(a, window, cx)));
                        }
                        menu
                    })
                    .into_any_element()
            }
            _ => main.into_any_element(),
        }
    }
}

fn action_icon(action: ShipAction) -> Icon {
    match action {
        ShipAction::Commit => Icon::new(Lucide::GitCommitHorizontal),
        ShipAction::Push | ShipAction::Publish => Icon::new(IconName::ArrowUp),
        ShipAction::Pull => Icon::new(IconName::ArrowDown),
        ShipAction::Sync => Icon::new(IconName::RefreshCw),
        ShipAction::CreatePullRequest | ShipAction::View => Icon::new(Lucide::GitPullRequest),
        ShipAction::Merge => Icon::new(Lucide::GitMerge),
        ShipAction::FixChecks => Icon::new(Lucide::Wrench),
        ShipAction::Init => Icon::new(Lucide::GitBranch),
        ShipAction::PublishRepo => Icon::new(IconName::ArrowUp),
        ShipAction::Repositories => Icon::new(Lucide::FolderTree),
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::{ShipAction, disabled_reason, menu_actions, next_action, status_text};

    fn with(stage: ShipStage) -> ShipState {
        ShipState { stage, forge: Some(ForgeKind::GitHub), has_remote: true, ..Default::default() }
    }

    #[test]
    fn disabled_actions_say_why() {
        let mut s = with(ShipStage::Committed);
        s.branch = Some("topic".into());
        s.ahead = 1;
        assert_eq!(disabled_reason(&s, ShipAction::Pull).as_deref(), Some("Not on the remote yet: publish the branch first"));
        assert_eq!(disabled_reason(&s, ShipAction::Push), None);
        assert_eq!(disabled_reason(&s, ShipAction::Commit).as_deref(), Some("No changes to commit"));
        s.has_remote = false;
        assert_eq!(disabled_reason(&s, ShipAction::Push).as_deref(), Some("No remote: add one to share this branch"));
        s.detached = true;
        assert_eq!(disabled_reason(&s, ShipAction::Push).as_deref(), Some("HEAD is detached: check out a branch first"));
        let mut s = with(ShipStage::Pushed);
        s.upstream = true;
        assert_eq!(disabled_reason(&s, ShipAction::Publish).as_deref(), Some("Already on the remote"));
        s.on_default = true;
        assert_eq!(disabled_reason(&s, ShipAction::CreatePullRequest).as_deref(), Some("Can’t open a pull request from the default branch"));
        assert!(menu_actions(&s).iter().all(|(a, on)| *on == disabled_reason(&s, *a).is_none() || !on));
    }

    #[test]
    fn every_stage_offers_its_next_step() {
        assert_eq!(next_action(&with(ShipStage::NoRepo)), None);
        assert_eq!(next_action(&with(ShipStage::Clean)), None);
        assert_eq!(next_action(&with(ShipStage::Uncommitted)), Some(ShipAction::Commit));
        assert_eq!(next_action(&with(ShipStage::Committed)), Some(ShipAction::Push));
        assert_eq!(next_action(&with(ShipStage::Pushed)), Some(ShipAction::CreatePullRequest));
        let mut signed_out = with(ShipStage::Pushed);
        signed_out.note = Some("gh isn’t signed in".into());
        assert_eq!(next_action(&signed_out), None, "no pull request without a host");
        assert_eq!(next_action(&with(ShipStage::ChecksFailed)), Some(ShipAction::FixChecks));
        assert_eq!(next_action(&with(ShipStage::Mergeable)), Some(ShipAction::Merge));
        let mut auto = with(ShipStage::Mergeable);
        auto.auto_merge = true;
        assert_eq!(next_action(&auto), Some(ShipAction::View));
        assert_eq!(next_action(&with(ShipStage::Merged)), Some(ShipAction::View));
    }

    #[test]
    fn the_menu_offers_what_can_run_now() {
        let mut s = with(ShipStage::Uncommitted);
        s.files = 2;
        s.branch = Some("topic".into());
        let enabled = |s: &ShipState| -> Vec<ShipAction> { menu_actions(s).into_iter().filter(|(_, on)| *on).map(|(a, _)| a).collect() };
        assert_eq!(enabled(&s), [ShipAction::Commit, ShipAction::Publish, ShipAction::CreatePullRequest, ShipAction::Repositories]);
        s.stage = ShipStage::Pushed;
        s.files = 0;
        s.behind = 2;
        s.upstream = true;
        assert_eq!(enabled(&s), [ShipAction::Pull, ShipAction::Sync, ShipAction::CreatePullRequest, ShipAction::Repositories]);
        s.on_default = true;
        assert!(!enabled(&s).contains(&ShipAction::CreatePullRequest), "no pull request from the default branch");
        assert_eq!(enabled(&with(ShipStage::NoRepo)), [ShipAction::Init]);
        // No remote: the repository can be published.
        let mut local = with(ShipStage::Committed);
        local.branch = Some("main".into());
        local.has_remote = false;
        assert!(enabled(&local).contains(&ShipAction::PublishRepo));
    }

    #[test]
    fn push_is_held_back_while_the_branch_has_diverged() {
        let mut s = with(ShipStage::Committed);
        s.branch = Some("topic".into());
        (s.ahead, s.behind, s.upstream) = (2, 3, true);
        let why = disabled_reason(&s, ShipAction::Push).unwrap();
        assert!(why.contains("diverged") && why.contains("3 behind"), "{why}");
        assert!(menu_actions(&s).iter().any(|(a, on)| *a == ShipAction::Push && !on));
        assert_eq!(disabled_reason(&s, ShipAction::Sync), None, "sync is the way out");
        assert_eq!(disabled_reason(&s, ShipAction::PublishRepo).as_deref(), Some("Already has a remote"));
    }

    #[test]
    fn status_reads_like_the_state() {
        let mut s = with(ShipStage::Uncommitted);
        s.files = 6;
        assert_eq!(status_text(&s), "6 files");
        s.stage = ShipStage::Committed;
        s.ahead = 1;
        assert_eq!(status_text(&s), "1 commit to push");
        s.stage = ShipStage::ChecksRunning;
        s.pr = Some(PullRequest { number: 12, checks: ChecksSummary { passed: 3, pending: 2, ..Default::default() }, ..Default::default() });
        assert_eq!(status_text(&s), "#12 · checks 3/5");
        s.stage = ShipStage::Blocked;
        s.pr.as_mut().unwrap().review = ReviewDecision::ChangesRequested;
        assert_eq!(status_text(&s), "#12 · changes requested");
        s.forge = Some(ForgeKind::GitLab);
        s.stage = ShipStage::Merged;
        assert_eq!(status_text(&s), "!12 merged");
    }
}
