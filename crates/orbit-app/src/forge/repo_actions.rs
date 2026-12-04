//! Git actions beyond the pill's own steps:
//!
//! * **Publish repository**: a checkout with no remote gets a new
//!   repository on GitHub or GitLab (host, owner, name, visibility, SSH or
//!   HTTPS), added as `origin`, with the branch pushed.
//! * **Push hooks**: a push refused because the repository's `pre-push` hook
//!   isn't approved shows the hook's exact contents; approving pins those
//!   contents and pushes again.
//! * **Other repositories**: in a workspace holding several repositories,
//!   each one's commit, push, sync, publish and pull request.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

// ── Push hooks ───────────────────────────────────────────────────────────

/// Runs a git action; a push refused for an unapproved hook opens the
/// hook's review, which runs the action again once approved.
pub fn run_or_review_hooks(app: &Entity<AppState>, thread: ThreadId, command: GitCommand, title: &'static str, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Git(command.clone()), cx));
    super::activity::track(app, thread, cx);
    let app = app.clone();
    window
        .spawn(cx, async move |cx| {
            let Err(message) = task.await else { return };
            let _ = cx.update(|window, cx| {
                if is_hook_refusal(&message) {
                    review_hooks(app.clone(), thread, Some(command.clone()), window, cx);
                } else {
                    window.push_notification(crate::notify::error(message).title(title), cx);
                }
            });
        })
        .detach();
}

/// Shows the repository's push hooks; Approve pins their contents and runs
/// `retry`.
pub fn review_hooks(app: Entity<AppState>, thread: ThreadId, retry: Option<GitCommand>, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Git(GitCommand::Hooks { thread }), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Reply::Git(GitReply::Hooks(hooks))) = task.await else { return };
        let pending: Vec<RepoHook> = hooks.into_iter().filter(|h| !h.approved).collect();
        if pending.is_empty() {
            return;
        }
        let _ = handle.update(cx, |_, window, cx| {
            crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
                let theme = cx.theme().clone();
                let (app, pending_ok, retry) = (app.clone(), pending.clone(), retry.clone());
                let names = pending.iter().map(|h| h.name.as_str()).collect::<Vec<_>>().join(", ");
                dialog
                    .title(format!("Run this repository’s {names} hook?"))
                    .w(px(600.))
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().text_sm().text_color(theme.muted_foreground).child(
                                "Orbit’s own git commands run no repository hooks. This one runs before a push, with your permissions. Approve it only if you trust what it does; a change to it asks again.",
                            ))
                            .children(pending.iter().map(|hook| {
                                v_flex()
                                    .gap_1()
                                    .child(div().text_xs().text_color(theme.muted_foreground).child(hook.path.clone()))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("hook-{}", hook.name)))
                                            .max_h(px(260.))
                                            .overflow_y_scroll()
                                            .p_2()
                                            .rounded(theme.radius)
                                            .bg(theme.muted)
                                            .font_family(theme.mono_font_family.clone())
                                            .text_xs()
                                            .child(hook.contents.clone()),
                                    )
                            })),
                    )
                    .footer(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .child(DialogClose::new().child(Button::new("hook-cancel").outline().label("Don’t push")))
                            .child(DialogAction::new().child(Button::new("hook-approve").primary().label("Approve and push"))),
                    )
                    .on_ok(move |_, window, cx| {
                        let commands: Vec<Command> = pending_ok
                            .iter()
                            .map(|h| Command::Threads(ThreadsCommand::ApproveHook { thread, hook: h.name.clone(), digest: h.digest.clone(), approve: true }))
                            .collect();
                        let approvals: Vec<_> = commands.into_iter().map(|c| app.update(cx, |app, cx| app.call(c, cx))).collect();
                        let (app, retry) = (app.clone(), retry.clone());
                        window
                            .spawn(cx, async move |cx| {
                                for approval in approvals {
                                    if let Err(message) = approval.await {
                                        let _ = cx.update(|window, cx| window.push_notification(crate::notify::error(message), cx));
                                        return;
                                    }
                                }
                                if let Some(command) = retry {
                                    let _ = cx.update(|window, cx| run_or_review_hooks(&app, thread, command, "Couldn’t push", window, cx));
                                }
                            })
                            .detach();
                        true
                    })
            });
        });
    })
    .detach();
}

// ── Publish repository ───────────────────────────────────────────────────

struct PublishForm {
    host: ForgeKind,
    private: bool,
    ssh: bool,
    owner: Entity<InputState>,
    name: Entity<InputState>,
    description: Entity<InputState>,
}

impl PublishForm {
    fn spec(&self, cx: &App) -> NewRemoteRepo {
        NewRemoteRepo {
            host: self.host,
            owner: self.owner.read(cx).value().trim().to_owned(),
            name: self.name.read(cx).value().trim().to_owned(),
            private: self.private,
            ssh: self.ssh,
            description: self.description.read(cx).value().trim().to_owned(),
        }
    }
}

/// Why a repository name can't be used, as the engine checks it.
fn name_problem(name: &str) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Some("Give the repository a name.");
    }
    if name.len() > 100 || name == "." || name == ".." || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Some("Use letters, digits, - _ and . only.");
    }
    None
}

impl Render for PublishForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let label = |text: &'static str| div().text_sm().font_weight(FontWeight::MEDIUM).child(text);
        let pick = |id: &'static str, text: &'static str, on: bool| Button::new(id).small().outline().label(text).selected(on);
        let problem = name_problem(&self.name.read(cx).value());
        v_flex()
            .gap_3()
            .child(
                v_flex().gap_1().child(label("Host")).child(
                    h_flex()
                        .gap_1()
                        .child(pick("publish-github", "GitHub", self.host == ForgeKind::GitHub).on_click(cx.listener(|this, _, _, cx| {
                            this.host = ForgeKind::GitHub;
                            cx.notify();
                        })))
                        .child(pick("publish-gitlab", "GitLab", self.host == ForgeKind::GitLab).on_click(cx.listener(|this, _, _, cx| {
                            this.host = ForgeKind::GitLab;
                            cx.notify();
                        }))),
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(v_flex().flex_1().gap_1().child(label("Owner")).child(Input::new(&self.owner)))
                    .child(v_flex().flex_1().gap_1().child(label("Name")).child(Input::new(&self.name))),
            )
            .child(div().text_xs().text_color(if problem.is_some() { theme.danger } else { theme.muted_foreground }).child(
                problem.unwrap_or("Owner empty: your own account. A group or organization you belong to works too."),
            ))
            .child(v_flex().gap_1().child(label("Description")).child(Input::new(&self.description)))
            .child(
                h_flex()
                    .gap_4()
                    .child(
                        v_flex().gap_1().child(label("Visibility")).child(
                            h_flex()
                                .gap_1()
                                .child(pick("publish-private", "Private", self.private).on_click(cx.listener(|this, _, _, cx| {
                                    this.private = true;
                                    cx.notify();
                                })))
                                .child(pick("publish-public", "Public", !self.private).on_click(cx.listener(|this, _, _, cx| {
                                    this.private = false;
                                    cx.notify();
                                }))),
                        ),
                    )
                    .child(
                        v_flex().gap_1().child(label("Remote address")).child(
                            h_flex()
                                .gap_1()
                                .child(pick("publish-https", "HTTPS", !self.ssh).on_click(cx.listener(|this, _, _, cx| {
                                    this.ssh = false;
                                    cx.notify();
                                })))
                                .child(pick("publish-ssh", "SSH", self.ssh).on_click(cx.listener(|this, _, _, cx| {
                                    this.ssh = true;
                                    cx.notify();
                                }))),
                        ),
                    ),
            )
    }
}

/// The publish wizard for `thread`'s checkout.
pub fn publish_repository(app: Entity<AppState>, thread: ThreadId, window: &mut Window, cx: &mut App) {
    let state = app.read(cx).state();
    let folder = state
        .threads
        .get(&thread)
        .and_then(|t| t.project)
        .and_then(|p| state.projects.iter().find(|x| x.id == p))
        .and_then(|p| std::path::Path::new(&p.path).file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let name: String = folder.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    let form = cx.new(|cx| PublishForm {
        host: ForgeKind::GitHub,
        private: true,
        ssh: false,
        owner: cx.new(|cx| InputState::new(window, cx).placeholder("Your account")),
        name: cx.new(|cx| InputState::new(window, cx).default_value(name)),
        description: cx.new(|cx| InputState::new(window, cx).placeholder("Optional")),
    });
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (form_ok, app) = (form.clone(), app.clone());
        let valid = name_problem(&form.read(cx).name.read(cx).value()).is_none();
        dialog
            .title("Publish repository")
            .w(px(520.))
            .child(form.clone())
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("publish-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("publish-ok").primary().label("Create and push").disabled(!valid))),
            )
            .on_ok(move |_, window, cx| {
                let spec = form_ok.read(cx).spec(cx);
                if name_problem(&spec.name).is_some() {
                    return false;
                }
                let command = GitCommand::PublishRepo { thread, repo: Box::new(spec) };
                let task = app.update(cx, |app, cx| app.call(Command::Git(command), cx));
                super::activity::track(&app, thread, cx);
                window
                    .spawn(cx, async move |cx| {
                        let result = task.await;
                        let _ = cx.update(|window, cx| match result {
                            Ok(Reply::Text(url)) => window.push_notification(
                                gpui_kit::component::notification::Notification::success(format!("Published to {url}")),
                                cx,
                            ),
                            Ok(_) => {}
                            Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t publish the repository"), cx),
                        });
                    })
                    .detach();
                true
            })
    });
}

// ── Other repositories ───────────────────────────────────────────────────

struct ReposView {
    app: Entity<AppState>,
    thread: ThreadId,
    repos: Option<Result<Vec<WorkspaceRepo>, String>>,
    message: Entity<InputState>,
    _load: Task<()>,
    _typing: Subscription,
}

impl ReposView {
    fn load(&mut self, cx: &mut Context<Self>) {
        let task = self.app.update(cx, |app, cx| app.call(Command::Git(GitCommand::Repos { thread: self.thread }), cx));
        self._load = cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(Reply::Git(GitReply::Repos(list))) => Ok(list),
                Ok(_) => Err("Orbit didn’t expect that answer.".to_owned()),
                Err(message) => Err(message),
            };
            let _ = this.update(cx, |this, cx| {
                this.repos = Some(result);
                cx.notify();
            });
        });
    }

    fn act(&mut self, repo: String, action: RepoAction, window: &mut Window, cx: &mut Context<Self>) {
        let command = GitCommand::InRepo { thread: self.thread, repo: repo.clone(), action };
        let task = self.app.update(cx, |app, cx| app.call(Command::Git(command.clone()), cx));
        let app = self.app.clone();
        let thread = self.thread;
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Err(message) if is_hook_refusal(&message) => review_hooks(app, thread, Some(command), window, cx),
                    Err(message) => window.push_notification(crate::notify::error(message).title(format!("Git actions for {repo}")), cx),
                    Ok(Reply::PullRequest { url }) => cx.open_url(&url),
                    Ok(_) => {}
                }
                this.load(cx);
            });
        })
        .detach();
    }
}

impl Render for ReposView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let message = self.message.read(cx).value().trim().to_owned();
        let list: AnyElement = match &self.repos {
            None => div().text_sm().text_color(theme.muted_foreground).child("Reading the repositories…").into_any_element(),
            Some(Err(e)) => div().text_sm().text_color(theme.danger).child(e.clone()).into_any_element(),
            Some(Ok(repos)) if repos.is_empty() => {
                div().text_sm().text_color(theme.muted_foreground).child("No repositories in this workspace.").into_any_element()
            }
            Some(Ok(repos)) => v_flex()
                .gap_1()
                .children(repos.iter().map(|repo| {
                    let path = repo.path.clone();
                    let shown = if path.is_empty() { "This workspace".to_owned() } else { path.clone() };
                    let mut facts = vec![repo.branch.clone().unwrap_or_else(|| "detached".into())];
                    if repo.changed > 0 {
                        facts.push(format!("{} changed", repo.changed));
                    }
                    if repo.ahead > 0 {
                        facts.push(format!("{} to push", repo.ahead));
                    }
                    if repo.behind > 0 {
                        facts.push(format!("{} behind", repo.behind));
                    }
                    let key = |what: &str| SharedString::from(format!("repo-{what}-{path}"));
                    let act = |action: RepoAction| {
                        let path = path.clone();
                        cx.listener(move |this, _, window, cx| this.act(path.clone(), action.clone(), window, cx))
                    };
                    let commit = RepoAction::Commit { message: message.clone(), paths: vec![], branch: None, push: false };
                    let commit_push = RepoAction::Commit { message: message.clone(), paths: vec![], branch: None, push: true };
                    let title = if message.is_empty() { repo.branch.clone().unwrap_or_default() } else { message.clone() };
                    let pr = RepoAction::PullRequest { title, body: String::new() };
                    h_flex()
                        .gap_2()
                        .py_1p5()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().truncate().child(shown))
                                .child(div().text_xs().text_color(theme.muted_foreground).child(facts.join(" · "))),
                        )
                        .child(
                            Button::new(key("commit"))
                                .xsmall()
                                .outline()
                                .label("Commit")
                                .disabled(repo.changed == 0 || message.is_empty())
                                .on_click(act(commit)),
                        )
                        .child(
                            Button::new(key("commit-push"))
                                .xsmall()
                                .outline()
                                .label("Commit and push")
                                .disabled(repo.changed == 0 || message.is_empty() || !repo.has_remote)
                                .on_click(act(commit_push)),
                        )
                        .when(repo.upstream.is_some(), |el| {
                            el.child(Button::new(key("sync")).xsmall().ghost().label("Sync").on_click(act(RepoAction::Sync)))
                        })
                        .when(repo.upstream.is_none() && repo.has_remote && repo.branch.is_some(), |el| {
                            el.child(Button::new(key("publish")).xsmall().ghost().label("Publish").on_click(act(RepoAction::Publish)))
                        })
                        .when(repo.has_remote && repo.branch.is_some(), |el| {
                            el.child(Button::new(key("pr")).xsmall().ghost().label("Create pull request").on_click(act(pr)))
                        })
                }))
                .into_any_element(),
        };
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Commit message"))
                    .child(Input::new(&self.message))
                    .child(div().text_xs().text_color(theme.muted_foreground).child("Used by Commit in any repository below, and as a pull request’s title.")),
            )
            .child(div().id("repos-list").max_h(px(360.)).overflow_y_scroll().child(list))
    }
}

/// The repositories of `thread`'s workspace, each with its git actions.
pub fn other_repositories(app: Entity<AppState>, thread: ThreadId, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| {
        let message = cx.new(|cx| InputState::new(window, cx).placeholder("What changed"));
        // Commit is offered once there is a message.
        let typing = cx.subscribe(&message, |_, _, _: &gpui_kit::component::input::InputEvent, cx| cx.notify());
        let mut view = ReposView { app, thread, repos: None, message, _load: Task::ready(()), _typing: typing };
        view.load(cx);
        view
    });
    let observed = view.clone();
    crate::ui::open_dialog(window, cx, move |dialog, _, _| {
        dialog
            .title("Repositories")
            .w(px(680.))
            .child(observed.clone())
            .footer(h_flex().justify_end().child(DialogClose::new().child(Button::new("repos-done").outline().label("Done"))))
    });
    let _ = view;
}

#[cfg(test)]
mod tests {
    use super::name_problem;

    #[test]
    fn repository_names_are_checked_before_sending() {
        assert_eq!(name_problem("orbit-site"), None);
        assert!(name_problem("").is_some());
        assert!(name_problem("a b").is_some());
        assert!(name_problem("..").is_some());
    }
}
