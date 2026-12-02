//! Pull requests and issues: lists per project (and per tracker), a pull
//! request with its checks and conversation, to comment on, review,
//! merge or close; an issue with its comments, to triage (comment, close
//! or reopen, label, assign) or start a thread on.

use nsh_base::{text_view, theme};
use nsh_core::prelude::*;
use orbit_mobile::{CommentRow, IssueChange, IssueDetailRow, IssueRow, PrChange, PrDetail, PrList, PrRow, ProjectRow};

use crate::store::{Route, Store};
use crate::ui::{Tone, button, caption, card, section_title, text_button};

const TRACKERS: [(&str, &str); 4] = [("github", "GitHub"), ("gitlab", "GitLab"), ("linear", "Linear"), ("jira", "Jira")];

/// A row of choices, the chosen one in the accent color.
fn chips<T: Clone + PartialEq + 'static>(options: Vec<(T, String)>, chosen: Signal<T>, on_pick: impl Fn(T) + Copy + 'static) -> impl IntoElement {
    view().flex_row().flex_wrap().gap_1().px_3().py_1().child(
        options
            .into_iter()
            .map(|(value, label)| {
                let picked = value.clone();
                let is = value.clone();
                text(label.clone())
                    .role(AccessibilityRole::Button)
                    .label(label)
                    .px_2()
                    .py_1()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || if chosen.with(|c| *c == is) { theme().primary } else { theme().muted_foreground })
                    .on_press(move || {
                        chosen.set(picked.clone());
                        on_pick(picked.clone());
                    })
            })
            .collect::<Vec<_>>(),
    )
}

fn project_chips(project: Signal<Option<u64>>, reload: impl Fn() + Copy + 'static) -> impl IntoElement {
    let store = Store::get();
    dynamic(move || {
        let projects: Vec<(Option<u64>, String)> = store.projects.with(|p| p.iter().map(|p: &ProjectRow| (Some(p.id), p.name.clone())).collect());
        chips(projects, project, move |_| reload()).into_element()
    })
}

/// Picks the first project once the list arrives, when none is picked.
fn first_project(project: Signal<Option<u64>>, load: impl Fn() + Copy + 'static) {
    let store = Store::get();
    effect(move || {
        let first = store.projects.with(|p| p.first().map(|p| p.id));
        if project.get_untracked().is_none() && first.is_some() {
            project.set(first);
            load();
        }
    });
}

fn field(placeholder: &'static str, value: Signal<String>, test_id: &'static str) -> impl IntoElement {
    nsh_base::input()
        .test_id(test_id)
        .label(placeholder)
        .placeholder(placeholder)
        .multiline(true)
        .value(move || value.get())
        .on_change(move |t: &str| value.set(t.to_owned()))
        .px_3()
        .py(px(8.0))
        .border_1()
        .rounded(move || theme().radius)
        .border_color(move || theme().input)
        .text_color(move || theme().foreground)
}

fn conversation(items: Vec<CommentRow>) -> impl IntoElement {
    view().child(
        items
            .into_iter()
            .map(|c| {
                card()
                    .mx_3()
                    .mt_2()
                    .child(caption(SharedString::from(format!("{} {}", c.author, c.what))))
                    .child((!c.body.trim().is_empty()).then(|| text_view().markdown(Some(SharedString::from(c.body))).text_color(move || theme().card_foreground)))
            })
            .collect::<Vec<_>>(),
    )
}

/// The pull requests of a project.
pub fn pull_requests_view() -> impl IntoElement {
    let store = Store::get();
    let project = signal(store.projects.with_untracked(|p| p.first().map(|p| p.id)));
    let list = signal(PrList::Open);
    let rows = signal(None::<Vec<PrRow>>);
    let note = signal(None::<String>);
    let load = move || {
        let (Some(core), Some(project)) = (store.core(), project.get_untracked()) else { return };
        rows.set(None);
        let which = list.get_untracked();
        spawn(async move {
            match core.pull_requests(project, which, false).await {
                Ok((items, stale)) => {
                    rows.set(Some(items));
                    note.set(stale);
                }
                Err(e) => {
                    rows.set(Some(Vec::new()));
                    note.set(Some(e.message));
                }
            }
        });
    };
    load();
    first_project(project, load);
    view()
        .flex_1()
        .child(project_chips(project, load))
        .child(chips(PrList::ALL.iter().map(|l| (*l, l.label().to_owned())).collect(), list, move |_| load()))
        .child(when(move || note.with(Option::is_some), move || caption(move || note.get().unwrap_or_default()).px_4()))
        .child(when(move || project.with(Option::is_none), || caption("Add a project on the computer first.").px_4()))
        .child(when(move || rows.with(Option::is_none) && project.with(Option::is_some), || caption("Reading pull requests…").px_4()))
        .child(
            scroll().flex_1().child(each(
                move || rows.get().unwrap_or_default(),
                |r: &PrRow| format!("{r:?}"),
                move |r, _| {
                    let r = r.get_untracked();
                    let number = r.number;
                    let mut detail = vec![format!("#{} · {} · {}", r.number, r.author, r.state)];
                    if !r.checks.is_empty() {
                        detail.push(r.checks.clone());
                    }
                    if !r.review.is_empty() {
                        detail.push(r.review.clone());
                    }
                    view()
                        .role(AccessibilityRole::Button)
                        .label(r.title.clone())
                        .px_4()
                        .py_3()
                        .gap_1()
                        .border_b_1()
                        .border_color(move || theme().border)
                        .on_press(move || {
                            if let Some(project) = project.get_untracked() {
                                store.push(Route::PullRequest(project, number));
                            }
                        })
                        .child(text(r.title.clone()).text_size(px(16.0)).text_color(move || theme().foreground))
                        .child(caption(SharedString::from(detail.join(" · "))))
                },
            )),
        )
}

/// One pull request.
pub fn pull_request_view(project: u64, number: u64) -> impl IntoElement {
    let store = Store::get();
    let detail = signal(None::<PrDetail>);
    let error = signal(None::<String>);
    let reply = signal(String::new());
    let method = signal(String::new());
    let load = move || {
        let Some(core) = store.core() else { return };
        spawn(async move {
            match core.pull_request(project, number).await {
                Ok(d) => {
                    if method.with_untracked(String::is_empty) {
                        method.set(d.merge_methods.first().cloned().unwrap_or_default());
                    }
                    detail.set(Some(d));
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    load();
    let act = move |change: PrChange, done: &'static str| {
        let (Some(core), Some(d)) = (store.core(), detail.get_untracked()) else { return };
        spawn(async move {
            match core.change_pull_request(project, number, d.head_sha, change).await {
                Ok(()) => {
                    store.say(done);
                    reply.set(String::new());
                    load();
                }
                Err(e) => store.say(e.message),
            }
        });
    };
    scroll().flex_1().child(dynamic(move || {
        if let Some(message) = error.get() {
            return caption(SharedString::from(message)).p_4().into_element();
        }
        let Some(d) = detail.get() else { return caption("Reading the pull request…").p_4().into_element() };
        let open = d.row.open;
        let draft = d.row.draft;
        let can_merge = d.can_merge;
        let checks = d.checks.iter().map(|c| format!("{} · {}", c.name, c.state)).collect::<Vec<_>>().join("\n");
        view()
            .pb_6()
            .child(
                view()
                    .px_4()
                    .pt_3()
                    .gap_1()
                    .child(text(d.row.title.clone()).text_size(px(18.0)).font_weight(FontWeight::SEMIBOLD).text_color(move || theme().foreground))
                    .child(caption(SharedString::from(format!("#{} · {} · {} · +{} −{} in {} files", d.row.number, d.row.state, d.row.branches, d.row.additions, d.row.deletions, d.changed_files))))
                    .child(caption(SharedString::from(d.mergeable.clone()))),
            )
            .child((!d.body.trim().is_empty()).then(|| view().px_4().pt_2().child(text_view().markdown(Some(SharedString::from(d.body.clone()))).text_color(move || theme().foreground))))
            .child(view().px_3().pt_2().child(text_button(format!("Changed files ({})", d.changed_files), move || store.push(Route::PullRequestDiff(project, number)))))
            .child((!checks.is_empty()).then(|| view().child(section_title("Checks")).child(caption(SharedString::from(checks)).px_4())))
            .child(section_title("Conversation"))
            .child(conversation(d.conversation.clone()))
            .child(open.then(|| {
                view()
                    .px_3()
                    .pt_3()
                    .gap_2()
                    .child(field("Comment or review", reply, "pr-reply"))
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .child(button("Comment", Tone::Secondary, move || !reply.with(|r| r.trim().is_empty()), move || act(PrChange::Comment(reply.get_untracked()), "Commented")))
                            .child(button("Approve", Tone::Primary, || true, move || act(PrChange::Approve(reply.get_untracked()), "Approved")))
                            .child(button("Request changes", Tone::Secondary, move || !reply.with(|r| r.trim().is_empty()), move || {
                                act(PrChange::RequestChanges(reply.get_untracked()), "Asked for changes")
                            })),
                    )
                    .child(section_title("Merge"))
                    .child(chips(d.merge_methods.iter().map(|m| (m.clone(), m.clone())).collect(), method, |_| {}))
                    .child(button("Merge", Tone::Primary, move || can_merge, move || {
                        act(PrChange::Merge { method: method.get_untracked(), auto: false, delete_branch: false }, "Merged")
                    }))
                    .child(view().flex_row().child(draft.then(|| text_button("Mark ready", move || act(PrChange::MarkReady, "Marked ready")))).child(
                        text_button("Close pull request", move || act(PrChange::Close, "Closed the pull request")),
                    ))
            }))
            .child((!open).then(|| view().px_3().pt_3().child(text_button("Reopen", move || act(PrChange::Reopen, "Reopened")))))
            .into_element()
    }))
}

/// Issues, by tracker.
pub fn issues_view() -> impl IntoElement {
    let store = Store::get();
    let project = signal(store.projects.with_untracked(|p| p.first().map(|p| p.id)));
    let tracker = signal("github".to_owned());
    let query = signal(String::new());
    let rows = signal(None::<Vec<IssueRow>>);
    let note = signal(None::<String>);
    let load = move || {
        let Some(core) = store.core() else { return };
        rows.set(None);
        let (p, t, q) = (project.get_untracked(), tracker.get_untracked(), query.get_untracked());
        spawn(async move {
            match core.issues(p, t, q, false).await {
                Ok((items, stale)) => {
                    rows.set(Some(items));
                    note.set(stale);
                }
                Err(e) => {
                    rows.set(Some(Vec::new()));
                    note.set(Some(e.message));
                }
            }
        });
    };
    load();
    first_project(project, load);
    view()
        .flex_1()
        .child(project_chips(project, load))
        .child(chips(TRACKERS.iter().map(|(id, label)| (id.to_string(), label.to_string())).collect(), tracker, move |_| load()))
        .child(
            view().px_3().py_1().child(
                nsh_base::input()
                    .test_id("issue-search")
                    .label("Search issues")
                    .placeholder("Assigned to you, or search")
                    .value(move || query.get())
                    .on_change(move |t: &str| query.set(t.to_owned()))
                    .on_submit(move |_: &str| load())
                    .px_3()
                    .py(px(8.0))
                    .border_1()
                    .rounded(move || theme().radius)
                    .border_color(move || theme().input)
                    .text_color(move || theme().foreground),
            ),
        )
        .child(when(move || note.with(Option::is_some), move || caption(move || note.get().unwrap_or_default()).px_4()))
        .child(when(move || rows.with(Option::is_none), || caption("Reading issues…").px_4()))
        .child(
            scroll().flex_1().child(each(
                move || rows.get().unwrap_or_default(),
                |r: &IssueRow| format!("{r:?}"),
                move |r, _| {
                    let r = r.get_untracked();
                    let (key, tracker_id) = (r.key.clone(), r.tracker.clone());
                    view()
                        .role(AccessibilityRole::Button)
                        .label(r.title.clone())
                        .px_4()
                        .py_3()
                        .gap_1()
                        .border_b_1()
                        .border_color(move || theme().border)
                        .on_press(move || store.push(Route::Issue(project.get_untracked(), tracker_id.clone(), key.clone())))
                        .child(text(r.title.clone()).text_size(px(16.0)).text_color(move || theme().foreground))
                        .child(caption(SharedString::from(format!("{} · {} · {} comments", r.key, r.state, r.comments))))
                },
            )),
        )
}

/// One issue, with triage.
pub fn issue_view(project: Option<u64>, tracker: String, key: String) -> impl IntoElement {
    let store = Store::get();
    let detail = signal(None::<IssueDetailRow>);
    let error = signal(None::<String>);
    let reply = signal(String::new());
    let label = signal(String::new());
    let who = signal(String::new());
    let ids = stored((tracker, key));
    let load = move || {
        let Some(core) = store.core() else { return };
        let (tracker, key) = ids.get();
        spawn(async move {
            match core.issue(project, tracker, key).await {
                Ok(d) => detail.set(Some(d)),
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    load();
    let act = move |change: IssueChange, done: &'static str| {
        let Some(core) = store.core() else { return };
        let (tracker, key) = ids.get();
        spawn(async move {
            match core.change_issue(project, tracker, key, change).await {
                Ok(()) => {
                    store.say(done);
                    reply.set(String::new());
                    label.set(String::new());
                    who.set(String::new());
                    load();
                }
                Err(e) => store.say(e.message),
            }
        });
    };
    let start = move || {
        let (Some(core), Some(project)) = (store.core(), project) else {
            store.say("Pick the issue's project to start a thread on it.");
            return;
        };
        let (tracker, key) = ids.get();
        spawn(async move {
            match core.start_from_issue(project, tracker, key, true).await {
                Ok(thread) => store.push(Route::Thread(thread)),
                Err(e) => store.say(e.message),
            }
        });
    };
    scroll().flex_1().child(dynamic(move || {
        if let Some(message) = error.get() {
            return caption(SharedString::from(message)).p_4().into_element();
        }
        let Some(d) = detail.get() else { return caption("Reading the issue…").p_4().into_element() };
        let open = d.row.open;
        let labels = d.row.labels.clone();
        view()
            .pb_6()
            .child(
                view()
                    .px_4()
                    .pt_3()
                    .gap_1()
                    .child(text(d.row.title.clone()).text_size(px(18.0)).font_weight(FontWeight::SEMIBOLD).text_color(move || theme().foreground))
                    .child(caption(SharedString::from(format!(
                        "{} · {} · by {}{}",
                        d.row.key,
                        d.row.state,
                        d.row.author,
                        if d.row.assignee.is_empty() { String::new() } else { format!(" · assigned to {}", d.row.assignee) }
                    )))),
            )
            .child((!d.body.trim().is_empty()).then(|| view().px_4().pt_2().child(text_view().markdown(Some(SharedString::from(d.body.clone()))).text_color(move || theme().foreground))))
            .child(section_title("Comments"))
            .child(conversation(d.comments.clone()))
            .child(section_title("Triage"))
            .child(
                view()
                    .px_3()
                    .gap_2()
                    .child(field("Comment", reply, "issue-reply"))
                    .child(button("Comment", Tone::Secondary, move || !reply.with(|r| r.trim().is_empty()), move || act(IssueChange::Comment(reply.get_untracked()), "Commented")))
                    .child(
                        view().flex_row().flex_wrap().child(
                            labels
                                .into_iter()
                                .map(|l| text_button(format!("Remove label {l}"), move || act(IssueChange::RemoveLabel(l.clone()), "Removed the label")))
                                .collect::<Vec<_>>(),
                        ),
                    )
                    .child(field("Add a label", label, "issue-label"))
                    .child(button("Add label", Tone::Secondary, move || !label.with(|l| l.trim().is_empty()), move || {
                        act(IssueChange::AddLabel(label.get_untracked().trim().to_owned()), "Added the label")
                    }))
                    .child(field("Assign to (login)", who, "issue-assignee"))
                    .child(button("Assign", Tone::Secondary, move || !who.with(|w| w.trim().is_empty()), move || {
                        act(IssueChange::Assign(who.get_untracked().trim().to_owned()), "Assigned")
                    }))
                    .child(button("Start a thread on it", Tone::Primary, || true, start))
                    .child(if open {
                        text_button("Close issue", move || act(IssueChange::Close, "Closed the issue")).into_element()
                    } else {
                        text_button("Reopen issue", move || act(IssueChange::Reopen, "Reopened the issue")).into_element()
                    }),
            )
            .into_element()
    }))
}
