//! Changing a pull request or an issue from its page: title and
//! description, task-list checkboxes, comments, labels, reviewers and
//! assignees, reactions, close and reopen, and reverting a merged pull
//! request. Each change goes to the host through
//! `ForgeCommand::EditPullRequest` or `EditIssue`, then the page reloads.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::ForgeView;
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

/// What is being changed: the pull request or the issue on show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Subject {
    Pr,
    Issue,
}

/// A list edited as comma-separated names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListKind {
    Labels,
    Reviewers,
    Assignees,
}

impl ListKind {
    fn title(self) -> &'static str {
        match self {
            ListKind::Labels => "Labels",
            ListKind::Reviewers => "Request reviewers",
            ListKind::Assignees => "Assignees",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            ListKind::Labels => "bug, needs review",
            ListKind::Reviewers | ListKind::Assignees => "alice, bob (logins; @me is you)",
        }
    }
}

/// A Markdown task-list item: its line, whether it is ticked, its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskItem {
    pub line: usize,
    pub done: bool,
    pub text: String,
}

/// The task-list items (`- [ ] …`, `* [x] …`) of a Markdown body, outside
/// code fences.
pub(crate) fn tasks(body: &str) -> Vec<TaskItem> {
    let mut fenced = false;
    let mut out = Vec::new();
    for (line, raw) in body.lines().enumerate() {
        let text = raw.trim_start();
        if text.starts_with("```") || text.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let Some(rest) = text.strip_prefix("- ").or_else(|| text.strip_prefix("* ")).or_else(|| text.strip_prefix("+ ")) else { continue };
        let (done, item) = match rest.get(..3) {
            Some("[ ]") => (false, &rest[3..]),
            Some("[x]" | "[X]") => (true, &rest[3..]),
            _ => continue,
        };
        out.push(TaskItem { line, done, text: item.trim().to_owned() });
    }
    out
}

/// `body` with the task on `line` ticked or not, every other byte kept.
pub(crate) fn set_task(body: &str, line: usize, done: bool) -> String {
    let mut out = String::with_capacity(body.len());
    for (ix, raw) in body.split_inclusive('\n').enumerate() {
        if ix == line {
            let mark = if done { "[x]" } else { "[ ]" };
            let indent = raw.len() - raw.trim_start().len();
            let at = indent + 2;
            if raw.get(at..at + 3).is_some_and(|m| matches!(m, "[ ]" | "[x]" | "[X]")) {
                out.push_str(&raw[..at]);
                out.push_str(mark);
                out.push_str(&raw[at + 3..]);
                continue;
            }
        }
        out.push_str(raw);
    }
    out
}

/// Comma- or newline-separated names, trimmed, without empties or repeats.
pub(crate) fn names(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in text.split([',', '\n']).map(str::trim).filter(|n| !n.is_empty()) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(name)) {
            out.push(name.to_owned());
        }
    }
    out
}

/// What to add and what to remove to go from `before` to `after`.
pub(crate) fn diff(before: &[String], after: &[String]) -> (Vec<String>, Vec<String>) {
    let has = |list: &[String], name: &str| list.iter().any(|n| n.eq_ignore_ascii_case(name));
    let add = after.iter().filter(|n| !has(before, n)).cloned().collect();
    let remove = before.iter().filter(|n| !has(after, n)).cloned().collect();
    (add, remove)
}

impl ForgeView {
    /// The title and description of what is on show.
    fn text_of(&self, subject: Subject) -> Option<(String, String)> {
        match subject {
            Subject::Pr => self.pr.value.as_ref().map(|d| (d.pr.title.clone(), d.body.clone())),
            Subject::Issue => self.issue.value.as_ref().map(|d| (d.issue.title.clone(), d.body.clone())),
        }
    }

    /// Sends a change to what is on show, then reloads it.
    pub(crate) fn send_edit(&mut self, subject: Subject, label: &'static str, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let command = match (subject, edit) {
            (Subject::Pr, Edit::Pr(edit)) => {
                let (Some(project), Some(number)) = (self.project, self.selected_pr) else { return };
                ForgeCommand::EditPullRequest { project, number, edit }
            }
            (Subject::Issue, Edit::Issue(edit)) => {
                let Some(key) = self.selected_issue.clone() else { return };
                ForgeCommand::EditIssue { project: self.project, tracker: self.tracker, key, edit }
            }
            _ => return,
        };
        self.busy = Some(label);
        let task = self.call(command, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Err(message) => window.push_notification(crate::notify::error(message).title(failure_title(label)), cx),
                    Ok(Reply::Text(url)) if url.starts_with("https://") => {
                        window.push_notification(Notification::success("Opened a pull request that reverts it."), cx);
                        ForgeView::open_url(&url, cx);
                    }
                    Ok(_) => {}
                }
                match subject {
                    Subject::Pr => {
                        this.load_prs(true, cx);
                        this.load_pr(true, cx);
                    }
                    Subject::Issue => {
                        this.load_issues(true, cx);
                        this.load_issue(true, cx);
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Ticks or unticks a task in the description.
    pub(crate) fn toggle_task(&mut self, subject: Subject, line: usize, done: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((title, body)) = self.text_of(subject) else { return };
        let body = set_task(&body, line, done);
        let edit = match subject {
            Subject::Pr => Edit::Pr(PrEdit::Describe { title, body }),
            Subject::Issue => Edit::Issue(IssueEdit::Describe { title, body }),
        };
        self.send_edit(subject, "task", edit, window, cx);
    }

    /// The title and description in a dialog.
    pub(crate) fn open_describe(&mut self, subject: Subject, window: &mut Window, cx: &mut Context<Self>) {
        let Some((title, body)) = self.text_of(subject) else { return };
        let title_input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let body_input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(6, 18).default_value(body));
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            let (view, title_input, body_input) = (view.clone(), title_input.clone(), body_input.clone());
            dialog
                .title(match subject {
                    Subject::Pr => "Edit pull request",
                    Subject::Issue => "Edit issue",
                })
                .w(px(640.))
                .child(
                    v_flex()
                        .gap_3()
                        .child(v_flex().gap_1().child(div().text_xs().text_color(muted).child("Title")).child(Input::new(&title_input)))
                        .child(v_flex().gap_1().child(div().text_xs().text_color(muted).child("Description")).child(Textarea::new(&body_input))),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("save").primary().label("Save"))),
                )
                .on_ok(move |_, window, cx| {
                    let title = title_input.read(cx).value().trim().to_owned();
                    if title.is_empty() {
                        return false;
                    }
                    let body = body_input.read(cx).value().to_string();
                    let edit = match subject {
                        Subject::Pr => Edit::Pr(PrEdit::Describe { title, body }),
                        Subject::Issue => Edit::Issue(IssueEdit::Describe { title, body }),
                    };
                    let _ = view.update(cx, |this, cx| this.send_edit(subject, "describe", edit, window, cx));
                    true
                })
        });
    }

    /// A comment in a dialog.
    pub(crate) fn open_comment(&mut self, subject: Subject, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 14).placeholder("Markdown"));
        crate::voice::register_field(crate::voice::Field::textarea(&input), cx);
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, input) = (view.clone(), input.clone());
            dialog
                .title("Comment")
                .w(px(560.))
                .child(Textarea::new(&input))
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("send-comment").primary().label("Comment"))),
                )
                .on_ok(move |_, window, cx| {
                    let body = input.read(cx).value().trim().to_owned();
                    if body.is_empty() {
                        return false;
                    }
                    let edit = match subject {
                        Subject::Pr => Edit::Pr(PrEdit::Comment { body }),
                        Subject::Issue => Edit::Issue(IssueEdit::Comment { body }),
                    };
                    let _ = view.update(cx, |this, cx| this.send_edit(subject, "comment", edit, window, cx));
                    true
                })
        });
    }

    /// Labels, reviewers or assignees as a comma-separated list.
    pub(crate) fn open_list(&mut self, subject: Subject, kind: ListKind, window: &mut Window, cx: &mut Context<Self>) {
        let before: Vec<String> = match (subject, kind) {
            (Subject::Pr, ListKind::Labels) => self.pr.value.as_ref().map(|d| d.pr.labels.clone()).unwrap_or_default(),
            (Subject::Issue, ListKind::Labels) => self.issue.value.as_ref().map(|d| d.issue.labels.clone()).unwrap_or_default(),
            (Subject::Issue, ListKind::Assignees) => self.issue.value.as_ref().and_then(|d| d.issue.assignee.clone()).into_iter().collect(),
            _ => Vec::new(),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(kind.placeholder()).default_value(before.join(", ")));
        // The host's people and labels, offered under the input.
        let candidate = match kind {
            ListKind::Labels => CandidateKind::Labels,
            ListKind::Reviewers => CandidateKind::Reviewers,
            ListKind::Assignees => CandidateKind::Assignees,
        };
        let suggestions = self.project.map(|project| {
            let load = self.call(ForgeCommand::Candidates { project, kind: candidate }, cx);
            let input = input.clone();
            cx.new(|cx| super::talk::Suggestions::new(input, load, cx))
        });
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, input, before) = (view.clone(), input.clone(), before.clone());
            dialog
                .title(kind.title())
                .w(px(480.))
                .child(Input::new(&input))
                .children(suggestions.clone())
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("save-list").primary().label(match kind {
                            ListKind::Reviewers => "Request",
                            _ => "Save",
                        }))),
                )
                .on_ok(move |_, window, cx| {
                    let after = names(&input.read(cx).value());
                    let (add, remove) = diff(&before, &after);
                    let edit = match (subject, kind) {
                        (_, ListKind::Reviewers) if add.is_empty() => return false,
                        (Subject::Pr, ListKind::Reviewers) => Edit::Pr(PrEdit::RequestReviewers { reviewers: add }),
                        _ if add.is_empty() && remove.is_empty() => return true,
                        (Subject::Pr, _) => Edit::Pr(PrEdit::Labels { add, remove }),
                        (Subject::Issue, ListKind::Labels) => Edit::Issue(IssueEdit::Labels { add, remove }),
                        (Subject::Issue, _) => Edit::Issue(IssueEdit::Assignees { add, remove }),
                    };
                    let _ = view.update(cx, |this, cx| this.send_edit(subject, "list", edit, window, cx));
                    true
                })
        });
    }

    /// Reverts the merged pull request on show, after a confirmation.
    pub(crate) fn confirm_revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.pr.value.clone() else { return };
        let sigil = self.forge_kind().review_sigil();
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(format!("Revert {sigil}{}?", detail.pr.number))
                .description(format!("Opens a new pull request that undoes “{}” on {}.", detail.pr.title, detail.pr.base))
                .show_cancel(true)
                .ok_text("Revert")
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| this.send_edit(Subject::Pr, "revert", Edit::Pr(PrEdit::Revert), window, cx));
                    true
                })
        });
    }
}

/// A change to either kind of item.
pub(crate) enum Edit {
    Pr(PrEdit),
    Issue(IssueEdit),
}

fn failure_title(label: &str) -> &'static str {
    match label {
        "comment" => "Couldn’t comment",
        "describe" | "task" => "Couldn’t save the description",
        "list" => "Couldn’t change it",
        "react" => "Couldn’t react",
        "revert" => "Couldn’t revert it",
        "state" => "Couldn’t change its state",
        _ => "Couldn’t change it",
    }
}

/// The row of edit buttons under a title: comment, edit, lists, react.
pub(crate) fn toolbar(view: &ForgeView, subject: Subject, cx: &mut Context<ForgeView>) -> Div {
    let busy = view.busy.is_some();
    let handle = cx.weak_entity();
    let id = |name: &str| SharedString::from(format!("forge-{subject:?}-{name}"));
    let react = {
        let handle = handle.clone();
        Button::new(id("react")).ghost().small().icon(Lucide::FaceSlightlySmilingPlus).named_tooltip("React").disabled(busy).dropdown_menu(move |mut menu, _, _| {
            for reaction in Reaction::ALL {
                let handle = handle.clone();
                menu = menu.item(PopupMenuItem::new(reaction.emoji()).on_click(move |_, window, cx| {
                    let edit = match subject {
                        Subject::Pr => Edit::Pr(PrEdit::React { reaction }),
                        Subject::Issue => Edit::Issue(IssueEdit::React { reaction }),
                    };
                    let _ = handle.update(cx, |this, cx| this.send_edit(subject, "react", edit, window, cx));
                }));
            }
            menu
        })
    };
    let mut row = h_flex()
        .gap_1()
        .child(
            Button::new(id("comment"))
                .small()
                .outline()
                .icon(Lucide::MessageSquare)
                .label("Comment…")
                .loading(view.busy == Some("comment"))
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.open_comment(subject, window, cx))),
        )
        .child(
            Button::new(id("edit"))
                .small()
                .ghost()
                .icon(Lucide::FilePen)
                .label("Edit…")
                .loading(view.busy == Some("describe"))
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.open_describe(subject, window, cx))),
        )
        .child(
            Button::new(id("labels"))
                .small()
                .ghost()
                .icon(Lucide::Tag)
                .label("Labels…")
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.open_list(subject, ListKind::Labels, window, cx))),
        );
    row = match subject {
        Subject::Pr => row.child(
            Button::new(id("reviewers"))
                .small()
                .ghost()
                .icon(Lucide::Users)
                .label("Reviewers…")
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.open_list(Subject::Pr, ListKind::Reviewers, window, cx))),
        ),
        Subject::Issue => row.child(
            Button::new(id("assignees"))
                .small()
                .ghost()
                .icon(Lucide::Users)
                .label("Assignees…")
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.open_list(Subject::Issue, ListKind::Assignees, window, cx))),
        ),
    };
    row.child(react)
}

/// The description's task list as checkboxes that save when ticked.
pub(crate) fn task_list(view: &ForgeView, subject: Subject, body: &str, cx: &mut Context<ForgeView>) -> Option<Div> {
    let items = tasks(body);
    if items.is_empty() {
        return None;
    }
    let done = items.iter().filter(|t| t.done).count();
    let busy = view.busy.is_some();
    let muted = cx.theme().muted_foreground;
    let rows = items.into_iter().map(|task| {
        let line = task.line;
        Checkbox::new(SharedString::from(format!("forge-{subject:?}-task-{line}")))
            .label(task.text.clone())
            .checked(task.done)
            .disabled(busy)
            .on_click(cx.listener(move |this, checked: &bool, window, cx| this.toggle_task(subject, line, *checked, window, cx)))
    });
    Some(
        v_flex()
            .gap_1p5()
            .child(div().text_xs().text_color(muted).child(format!("Tasks · {done} of {} done", tasks(body).len())))
            .children(rows),
    )
}

#[cfg(test)]
mod tests {
    use super::{TaskItem, diff, names, set_task, tasks};

    const BODY: &str = "Steps:\n- [ ] Write tests\n  * [x] Benchmarks\n```md\n- [ ] not a task\n```\n- plain item\n";

    #[test]
    fn task_lists_are_read_outside_code() {
        let found = tasks(BODY);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], TaskItem { line: 1, done: false, text: "Write tests".into() });
        assert_eq!(found[1], TaskItem { line: 2, done: true, text: "Benchmarks".into() });
    }

    #[test]
    fn ticking_changes_only_that_box() {
        let ticked = set_task(BODY, 1, true);
        assert_eq!(ticked, BODY.replacen("- [ ] Write tests", "- [x] Write tests", 1));
        assert_eq!(set_task(&ticked, 2, false), ticked.replacen("* [x] Benchmarks", "* [ ] Benchmarks", 1));
        assert_eq!(set_task(BODY, 6, true), BODY, "not a task: unchanged");
    }

    #[test]
    fn lists_become_adds_and_removes() {
        assert_eq!(names(" bug, ui ,\nBug, ,perf"), ["bug", "ui", "perf"]);
        let before = names("bug, wip");
        let (add, remove) = diff(&before, &names("Bug, perf"));
        assert_eq!((add, remove), (vec!["perf".to_owned()], vec!["wip".to_owned()]));
    }

    #[test]
    fn a_moved_head_is_recognised() {
        assert!(super::super::is_head_moved("GraphQL: Head branch was modified. Review and try the merge again. (mergePullRequest)"));
        assert!(!super::super::is_head_moved("Pull request is not mergeable: the base branch policy prohibits the merge."));
    }
}
