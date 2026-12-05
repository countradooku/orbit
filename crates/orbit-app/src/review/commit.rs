//! The commit dialog: which files go in, the message (written for you
//! when left empty), optionally a new branch for them, and whether to push.
//! Committing straight onto the project's default branch asks first and
//! offers a feature branch instead.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::AfterGit;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

/// A branch name from a thread's title: `orbit/fix-the-parser`.
pub fn suggested_branch(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() { "orbit/changes".into() } else { format!("orbit/{slug}") }
}

/// A generated branch name as the dialog uses it: under `orbit/` unless it
/// already has a type prefix (`fix/…` with Conventional Commits).
pub fn generated_branch(name: &str) -> String {
    let name = name.trim();
    if name.contains('/') { name.to_owned() } else { format!("orbit/{name}") }
}

/// What a commit of `chosen` of `all` files sends: an empty list means
/// every change.
pub fn commit_paths(all: &[FileChange], skipped: &HashSet<String>) -> Vec<String> {
    if skipped.is_empty() {
        return Vec::new();
    }
    all.iter().filter(|f| !skipped.contains(&f.path)).map(|f| f.path.clone()).collect()
}

/// Reads the checkout's changes, then opens the dialog. `context` (the
/// change as text) is what a message is written from.
pub fn open(app: Entity<AppState>, thread: ThreadId, context: String, after: AfterGit, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Git(GitCommand::Status { thread }), cx));
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                Ok(Reply::Git(GitReply::Status(status))) if status.files.is_empty() => {
                    window.push_notification("Nothing to commit: the working tree is clean.", cx)
                }
                Ok(Reply::Git(GitReply::Status(status))) => dialog(app, thread, context, *status, after, window, cx),
                Ok(_) => {}
                Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t read the changes"), cx),
            });
        })
        .detach();
}

/// The dialog's choices, shared by its controls and its buttons.
struct Choices {
    skipped: RefCell<HashSet<String>>,
    new_branch: Cell<bool>,
    push: Cell<bool>,
    busy: Rc<Cell<bool>>,
    /// A branch name is being written.
    naming: Rc<Cell<bool>>,
}

fn dialog(app: Entity<AppState>, thread: ThreadId, context: String, status: GitStatus, after: AfterGit, window: &mut Window, cx: &mut App) {
    let title = app.read(cx).state().threads.get(&thread).map(|t| crate::thread::display_title(t).to_owned()).unwrap_or_default();
    let message = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 10).placeholder("Leave empty to have one written"));
    crate::voice::register_field(crate::voice::Field::textarea(&message), cx);
    let branch = cx.new(|cx| InputState::new(window, cx).default_value(suggested_branch(&title)));
    let on_default = status.on_default();
    let choices = Rc::new(Choices {
        skipped: RefCell::default(),
        // On the default branch, a feature branch is the suggestion.
        new_branch: Cell::new(on_default),
        push: Cell::new(status.upstream.is_some()),
        busy: Rc::default(),
        naming: Rc::default(),
    });
    // The message is written while the dialog opens, unless one is typed.
    {
        let message = message.clone();
        super::dialogs::generate(&app, thread, TextTask::CommitMessage, context.clone(), choices.busy.clone(), window, cx, move |text, window, cx| {
            if message.read(cx).value().trim().is_empty() {
                message.update(cx, |m, cx| m.set_value(text, window, cx));
            }
        });
    }
    let status = Rc::new(status);
    window.open_dialog(cx, move |dialog, window, cx| {
        let theme = cx.theme().clone();
        let (app, after, choices, status) = (app.clone(), after.clone(), choices.clone(), status.clone());
        let (message, branch, context) = (message.clone(), branch.clone(), context.clone());
        let skipped = choices.skipped.borrow().clone();
        let chosen = status.files.len() - skipped.len();
        let current = status.branch.clone().unwrap_or_else(|| "this checkout".into());
        let to_default = on_default && !choices.new_branch.get();

        let header = {
            let (app, message, context, busy) = (app.clone(), message.clone(), context.clone(), choices.busy.clone());
            super::dialogs::field_header("Message", "generate-commit", choices.busy.get(), theme.muted_foreground, move |window, cx| {
                let message = message.clone();
                super::dialogs::generate(&app, thread, TextTask::CommitMessage, context.clone(), busy.clone(), window, cx, move |text, window, cx| {
                    message.update(cx, |m, cx| m.set_value(text, window, cx));
                });
            })
        };
        let all = {
            let (choices, status) = (choices.clone(), status.clone());
            Checkbox::new("commit-all")
                .label(format!("{chosen} of {} files", status.files.len()))
                .checked(chosen == status.files.len())
                .on_click(move |checked: &bool, window, _| {
                    let mut skipped = choices.skipped.borrow_mut();
                    if *checked {
                        skipped.clear();
                    } else {
                        skipped.extend(status.files.iter().map(|f| f.path.clone()));
                    }
                    window.refresh();
                })
        };
        let rows = status.files.iter().map(|f| {
            let (choices, path) = (choices.clone(), f.path.clone());
            let letter = match f.kind {
                ChangeKind::Added => "A",
                ChangeKind::Deleted => "D",
                ChangeKind::Renamed => "R",
                ChangeKind::Modified => "M",
            };
            h_flex()
                .gap_2()
                .text_sm()
                .child(
                    Checkbox::new(SharedString::from(format!("commit-file-{}", f.path)))
                        .accessibility_label(format!("Include {}", f.path))
                        .checked(!skipped.contains(&f.path))
                        .on_click(move |checked: &bool, window, _| {
                            let mut skipped = choices.skipped.borrow_mut();
                            if *checked {
                                skipped.remove(&path);
                            } else {
                                skipped.insert(path.clone());
                            }
                            window.refresh();
                        }),
                )
                .child(div().w(rems(0.75)).text_xs().text_color(theme.muted_foreground).child(letter))
                .child(div().flex_1().min_w_0().truncate().font_family(theme.mono_font_family.clone()).text_xs().child(f.path.clone()))
                .when(f.additions > 0, |el| el.child(div().text_xs().text_color(theme.success).child(format!("+{}", f.additions))))
                .when(f.deletions > 0, |el| el.child(div().text_xs().text_color(theme.danger).child(format!("−{}", f.deletions))))
        });
        let files = v_flex()
            .gap_1()
            .child(all)
            .child(
                v_flex()
                    .id("commit-files")
                    .max_h(rems(13.))
                    .overflow_y_scroll()
                    .gap_1()
                    .pl_6()
                    .children(rows),
            );
        let branch_toggle = {
            let choices = choices.clone();
            Checkbox::new("commit-new-branch")
                .label("Commit on a new branch")
                .checked(choices.new_branch.get())
                .on_click(move |checked: &bool, window, _| {
                    choices.new_branch.set(*checked);
                    window.refresh();
                })
        };
        let push_toggle = {
            let choices = choices.clone();
            Checkbox::new("commit-push")
                .label("Push after committing")
                .checked(choices.push.get())
                .on_click(move |checked: &bool, _, _| choices.push.set(*checked))
        };
        let default_note = to_default.then(|| {
            h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(theme.warning)
                .child(Icon::new(IconName::TriangleAlert).xsmall())
                .child(format!("{current} is the default branch; these changes skip review there."))
        });
        let commit_label = if to_default { format!("Commit to {current}") } else { "Commit".to_owned() };
        // The new branch's name, with a button that names it from the changes.
        let name_row = {
            let naming = choices.naming.get();
            let (app, branch, context, busy) = (app.clone(), branch.clone(), context.clone(), choices.naming.clone());
            h_flex().pl_6().gap_1().child(div().flex_1().child(Input::new(&branch).small())).child(
                Button::new("generate-branch")
                    .small()
                    .ghost()
                    .icon(Lucide::Sparkles)
                    .loading(naming)
                    .disabled(naming)
                    .named_tooltip("Name the branch from the changes")
                    .on_click(move |_, window, cx| {
                        let branch = branch.clone();
                        super::dialogs::generate(&app, thread, TextTask::BranchName, context.clone(), busy.clone(), window, cx, move |name, window, cx| {
                            branch.update(cx, |b, cx| b.set_value(generated_branch(&name), window, cx));
                        });
                    }),
            )
        };
        let _ = window;
        dialog
            .title("Commit changes")
            .w(px(560.))
            .child(
                v_flex()
                    .gap_4()
                    .child(v_flex().gap_1().child(header).child(Textarea::new(&message)))
                    .child(files)
                    .child(
                        v_flex()
                            .gap_2()
                            .child(branch_toggle)
                            .when(choices.new_branch.get(), |el| el.child(name_row))
                            .child(push_toggle)
                            .children(default_note),
                    ),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("commit").primary().label(commit_label).disabled(chosen == 0))),
            )
            .on_ok(move |_, window, cx| {
                let skipped = choices.skipped.borrow().clone();
                if skipped.len() == status.files.len() {
                    return false;
                }
                let new_branch = choices.new_branch.get().then(|| branch.read(cx).value().trim().to_owned());
                if new_branch.as_ref().is_some_and(|b| b.is_empty()) {
                    return false;
                }
                let plan = Plan {
                    thread,
                    message: message.read(cx).value().trim().to_owned(),
                    paths: commit_paths(&status.files, &skipped),
                    branch: new_branch,
                    push: choices.push.get(),
                    expected: status.branch.clone(),
                    context: context.clone(),
                };
                if on_default && plan.branch.is_none() {
                    // Ask once more: the default branch skips review.
                    let suggestion = branch.read(cx).value().trim().to_owned();
                    confirm_default(app.clone(), plan, current.clone(), suggestion, after.clone(), window, cx);
                } else {
                    run(app.clone(), plan, after.clone(), window, cx);
                }
                true
            })
    });
}

/// A commit to make.
#[derive(Clone)]
struct Plan {
    thread: ThreadId,
    /// Empty: written first.
    message: String,
    paths: Vec<String>,
    branch: Option<String>,
    push: bool,
    /// The branch the dialog showed: nothing is committed or pushed if the
    /// checkout has moved off it since.
    expected: Option<String>,
    context: String,
}

/// "Commit to main?" with a way out onto a feature branch.
fn confirm_default(app: Entity<AppState>, plan: Plan, current: String, suggestion: String, after: AfterGit, window: &mut Window, cx: &mut App) {
    let suggestion = if suggestion.is_empty() { "orbit/changes".to_owned() } else { suggestion };
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (app, plan, after, suggestion) = (app.clone(), plan.clone(), after.clone(), suggestion.clone());
        let branch_plan = Plan { branch: Some(suggestion.clone()), ..plan.clone() };
        let (branch_app, branch_after) = (app.clone(), after.clone());
        alert
            .title(format!("Commit to {current}?"))
            .description(format!(
                "{current} is the project’s default branch: the commit lands there without a review. Commit on {suggestion} instead to open a pull request from it."
            ))
            .footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel-default").outline().label("Cancel")))
                    .child(
                        Button::new("commit-feature-branch")
                            .outline()
                            .icon(Lucide::GitBranch)
                            .label(format!("Commit on {suggestion}"))
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                run(branch_app.clone(), branch_plan.clone(), branch_after.clone(), window, cx);
                            }),
                    )
                    .child(DialogAction::new().child(Button::new("commit-default").primary().label(format!("Commit to {current}")))),
            )
            .on_ok(move |_, window, cx| {
                run(app.clone(), plan.clone(), after.clone(), window, cx);
                true
            })
    });
}

/// Writes the message if there is none, then commits.
fn run(app: Entity<AppState>, plan: Plan, after: AfterGit, window: &mut Window, cx: &mut App) {
    if !plan.message.is_empty() {
        commit(app, plan, after, window, cx);
        return;
    }
    let (thread, context) = (plan.thread, plan.context.clone());
    let task = app.update(cx, |app, cx| app.call(Command::GenerateText { thread: Some(thread), task: TextTask::CommitMessage, input: context }, cx));
    window
        .spawn(cx, async move |cx| {
            let message = match task.await {
                Ok(Reply::Text(text)) if !text.trim().is_empty() => text.trim().to_owned(),
                // No writer at hand: the thread's title says what changed.
                _ => cx.update(|_, cx| app.read(cx).state().threads.get(&thread).map(|t| crate::thread::display_title(t).to_owned())).ok().flatten().unwrap_or_else(|| "Update files".into()),
            };
            let _ = cx.update(|window, cx| commit(app, Plan { message, ..plan }, after, window, cx));
        })
        .detach();
}

fn commit(app: Entity<AppState>, plan: Plan, after: AfterGit, window: &mut Window, cx: &mut App) {
    let command = GitCommand::Commit { thread: plan.thread, message: plan.message, paths: plan.paths, branch: plan.branch.clone(), push: plan.push, expected: plan.expected };
    let task = app.update(cx, |app, cx| app.call(Command::Git(command), cx));
    // The ship pill shows the progress; this says how it ended.
    crate::forge::activity::track(&app, plan.thread, cx);
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                match (result, &plan.branch) {
                    (Ok(Reply::Text(target)), _) => window.push_notification(Notification::success(format!("Committed and pushed to {target}")), cx),
                    (Ok(_), Some(branch)) => window.push_notification(Notification::success(format!("Committed on {branch}")), cx),
                    (Ok(_), None) => window.push_notification(Notification::success("Committed"), cx),
                    (Err(message), _) => window.push_notification(crate::notify::error(message).title("Couldn’t commit"), cx),
                }
                after(window, cx);
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{commit_paths, generated_branch, suggested_branch};

    #[test]
    fn generated_names_keep_their_type_prefix() {
        assert_eq!(generated_branch(" fix-login-redirect\n"), "orbit/fix-login-redirect");
        assert_eq!(generated_branch("feat/dark-mode"), "feat/dark-mode");
    }
    use orbit_proto::*;

    #[test]
    fn branch_names_come_from_the_title() {
        assert_eq!(suggested_branch("Fix the parser’s crash on empty input!"), "orbit/fix-the-parser-s-crash-on-empty-input");
        assert_eq!(suggested_branch("   "), "orbit/changes");
        assert!(suggested_branch(&"word ".repeat(30)).len() <= "orbit/".len() + 41);
    }

    #[test]
    fn every_file_is_an_empty_list_and_a_choice_names_its_files() {
        let file = |p: &str| FileChange { path: p.into(), kind: ChangeKind::Modified, additions: 1, deletions: 0 };
        let all = vec![file("a.rs"), file("b.rs"), file("c.rs")];
        assert!(commit_paths(&all, &HashSet::new()).is_empty());
        let skipped: HashSet<String> = ["b.rs".to_owned()].into();
        assert_eq!(commit_paths(&all, &skipped), ["a.rs", "c.rs"]);
    }
}
