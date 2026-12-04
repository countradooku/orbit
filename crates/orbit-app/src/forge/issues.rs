//! Issues from the project's host, Linear or Jira, and starting a thread
//! from one.

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::{ForgeView, glyph, integrations, list};
use crate::{format, ui};

/// The trackers the switcher offers: the project's own host, then the
/// account trackers.
fn trackers(view: &ForgeView) -> [TrackerKind; 3] {
    let own = TrackerKind::of_host(view.forge_kind()).unwrap_or(TrackerKind::GitHub);
    [own, TrackerKind::Linear, TrackerKind::Jira]
}

/// The state, "mine" and label choices, and saved views.
fn filter_button(view: &ForgeView, cx: &mut Context<ForgeView>) -> impl IntoElement {
    let (handle, query) = (cx.weak_entity(), view.issue_query.clone());
    let labels: Vec<String> = {
        let mut l: Vec<String> = view.issues.value.as_ref().map(|l| l.items.iter().flat_map(|i| i.labels.clone()).collect()).unwrap_or_default();
        l.extend(query.labels.iter().cloned());
        l.sort();
        l.dedup();
        l
    };
    let set = move |handle: &WeakEntity<ForgeView>, change: Box<dyn Fn(&mut IssueQuery)>, cx: &mut App| {
        let _ = handle.update(cx, |this, cx| {
            change(&mut this.issue_query);
            this.issue_query.limit = 0;
            this.issues.clear();
            this.load_issues(false, cx);
        });
    };
    let count = usize::from(query.state != IssueStateFilter::Open) + query.labels.len() + usize::from(!query.assignee.is_empty()) + usize::from(!query.author.is_empty());
    Button::new("forge-issue-filters")
        .ghost()
        .xsmall()
        .icon(Icon::new(crate::assets::Lucide::ListFilter))
        .when(count > 0, |b| b.label(count.to_string()).selected(true))
        .tooltip("State, labels and people")
        .dropdown_menu(move |mut menu, window, cx| {
            menu = menu.min_w(px(220.)).label("State");
            for state in IssueStateFilter::ALL {
                let handle = handle.clone();
                menu = menu.item(PopupMenuItem::new(state.label()).checked(query.state == state).on_click(move |_, _, cx| {
                    set(&handle, Box::new(move |q| q.state = state), cx)
                }));
            }
            menu = menu.separator().label("People");
            let (mine, h1) = (query.assignee == "@me", handle.clone());
            menu = menu.item(PopupMenuItem::new("Assigned to me").checked(mine).on_click(move |_, _, cx| {
                set(&h1, Box::new(move |q| q.assignee = if mine { String::new() } else { "@me".into() }), cx)
            }));
            let (authored, h2) = (query.author == "@me", handle.clone());
            menu = menu.item(PopupMenuItem::new("Created by me").checked(authored).on_click(move |_, _, cx| {
                set(&h2, Box::new(move |q| q.author = if authored { String::new() } else { "@me".into() }), cx)
            }));
            let (names, chosen, h3) = (labels.clone(), query.labels.clone(), handle.clone());
            menu = menu.separator().submenu(if chosen.is_empty() { "Labels".to_owned() } else { format!("Labels ({})", chosen.len()) }, window, cx, move |mut sub, _, _| {
                if names.is_empty() {
                    return sub.item(PopupMenuItem::new("No labels in this list").disabled(true));
                }
                for name in &names {
                    let (h, name, on) = (h3.clone(), name.clone(), chosen.contains(name));
                    sub = sub.item(PopupMenuItem::new(name.clone()).checked(on).on_click(move |_, _, cx| {
                        let name = name.clone();
                        set(&h, Box::new(move |q| if on { q.labels.retain(|l| *l != name) } else { q.labels.push(name.clone()) }), cx)
                    }));
                }
                sub
            });
            // Saved views, kept on the host.
            let views = super::source_control::get(cx).issue_views.clone();
            menu = menu.separator().label("Views");
            for v in views.iter() {
                let (h, v) = (handle.clone(), v.clone());
                menu = menu.item(PopupMenuItem::new(v.name.clone()).on_click(move |_, window, cx| {
                    let v = v.clone();
                    let _ = h.update(cx, |this, cx| this.apply_issue_view(&v, window, cx));
                }));
            }
            let save = handle.clone();
            menu = menu.item(PopupMenuItem::new("Save current view…").on_click(move |_, window, cx| {
                let _ = save.update(cx, |this, cx| this.open_save_issue_view(window, cx));
            }));
            if !views.is_empty() {
                let names: Vec<String> = views.iter().map(|v| v.name.clone()).collect();
                menu = menu.submenu("Delete a view", window, cx, move |mut sub, _, _| {
                    for name in &names {
                        let name = name.clone();
                        sub = sub.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                            super::source_control::update(cx, |s| s.issue_views.retain(|v| v.name != name));
                        }));
                    }
                    sub
                });
            }
            let clear = handle.clone();
            menu.separator().item(PopupMenuItem::new("Clear filters").on_click(move |_, _, cx| set(&clear, Box::new(|q| *q = IssueQuery::default()), cx)))
        })
}

impl ForgeView {
    fn apply_issue_view(&mut self, view: &IssueView, window: &mut Window, cx: &mut Context<Self>) {
        self.issue_query = view.query.clone();
        self.query.update(cx, |q, cx| q.set_value(view.query.text.clone(), window, cx));
        if self.tracker != view.tracker {
            self.tracker = view.tracker;
            self.selected_issue = None;
            self.issue.clear();
        }
        self.issues.clear();
        self.load_issues(false, cx);
    }

    fn open_save_issue_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("My open bugs"));
        let (tracker, mut query) = (self.tracker, self.issue_query.clone());
        query.text = self.query.read(cx).value().trim().to_owned();
        query.limit = 0;
        window.open_dialog(cx, move |dialog, _, _| {
            let (input, query) = (input.clone(), query.clone());
            dialog
                .title("Save view")
                .w(px(420.))
                .child(Input::new(&input))
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("save-issue-view").primary().label("Save view"))),
                )
                .on_ok(move |_, _, cx| {
                    let name = input.read(cx).value().trim().to_owned();
                    if name.is_empty() {
                        return false;
                    }
                    let view = IssueView { name: name.clone(), tracker, query: query.clone() };
                    super::source_control::update(cx, |s| {
                        s.issue_views.retain(|v| v.name != name);
                        s.issue_views.push(view);
                    });
                    true
                })
        });
    }

    /// A new issue: title, description, labels, assignees and (Linear,
    /// Jira) the team or project, defaulting to the project's binding.
    fn open_create_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let body = cx.new(|cx| TextareaState::new(window, cx).auto_grow(5, 16).placeholder("Describe it (Markdown)"));
        let labels = cx.new(|cx| InputState::new(window, cx).placeholder("Labels, comma separated"));
        let people = cx.new(|cx| InputState::new(window, cx).placeholder("Assignees, comma separated (@me is you)"));
        let team = cx.new(|cx| InputState::new(window, cx).placeholder("Team or project key (empty: the project’s)"));
        crate::voice::register_field(crate::voice::Field::textarea(&body), cx);
        let tracker = self.tracker;
        let account_tracker = !tracker.is_forge();
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (title, body, labels, people, team, view) = (title.clone(), body.clone(), labels.clone(), people.clone(), team.clone(), view.clone());
            dialog
                .title(format!("New {} issue", tracker.label()))
                .w(px(600.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(Input::new(&title))
                        .child(Textarea::new(&body))
                        .child(Input::new(&labels))
                        .child(Input::new(&people))
                        .when(account_tracker, |el| el.child(Input::new(&team))),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("create-issue").primary().label("Open issue"))),
                )
                .on_ok(move |_, window, cx| {
                    let issue = NewIssue {
                        title: title.read(cx).value().trim().to_owned(),
                        body: body.read(cx).value().to_string(),
                        labels: super::edit::names(&labels.read(cx).value()),
                        assignees: super::edit::names(&people.read(cx).value()),
                        team: team.read(cx).value().trim().to_owned(),
                    };
                    if issue.title.is_empty() {
                        return false;
                    }
                    let _ = view.update(cx, |this, cx| this.create_issue(issue, window, cx));
                    true
                })
        });
    }

    fn create_issue(&mut self, issue: NewIssue, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = Some("create-issue");
        let task = self.call(ForgeCommand::CreateIssue { project: self.project, tracker: self.tracker, issue }, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(Reply::Forge(ForgeReply::Created { key, .. })) => {
                        window.push_notification(gpui_kit::component::notification::Notification::success(format!("Opened {key}.")), cx);
                        this.selected_issue = Some(key);
                        this.issue.clear();
                        this.load_issues(true, cx);
                        this.load_issue(true, cx);
                    }
                    Ok(_) => {}
                    Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t open the issue"), cx),
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Loads the page of comments before those shown.
    fn load_older_comments(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.selected_issue.clone() else { return };
        let page = self.comment_page + 1;
        let task = self.call(ForgeCommand::IssueComments { project: self.project, tracker: self.tracker, key, page }, cx);
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Forge(ForgeReply::Comments { comments, more })) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.comment_page = page;
                    let mut all = comments;
                    all.append(&mut this.older_comments);
                    this.older_comments = all;
                    if let Some(d) = this.issue.value.as_mut() {
                        d.more_comments = more;
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

pub fn render(view: &mut ForgeView, window: &mut Window, cx: &mut Context<ForgeView>) -> impl IntoElement {
    let choices = trackers(view);
    let selected = choices.iter().position(|t| *t == view.tracker).unwrap_or(0);
    let head = v_flex()
        .flex_none()
        .px_3()
        .py_2()
        .gap_2()
        .child(
            TabBar::new("forge-tracker")
                .segmented()
                .xsmall()
                .selected_index(selected)
                .on_click(cx.listener(move |this, ix: &usize, _, cx| this.set_tracker(choices[*ix], cx)))
                .children(choices.iter().map(|t| Tab::new().label(t.label()))),
        )
        .child(
            h_flex()
                .gap_1()
                // The same size as the pull request list's search, so the
                // two pages' toolbars line up when switching between them.
                .child(div().flex_1().min_w_0().child(Input::new(&view.query).xsmall().prefix(Icon::new(IconName::Search).xsmall()).cleanable(true)))
                .child(filter_button(view, cx))
                .child(
                    Button::new("forge-new-issue")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Plus)
                        .tooltip(format!("New {} issue", view.tracker.label()))
                        .loading(view.busy == Some("create-issue"))
                        .disabled(view.busy.is_some() || !integrations::get(cx).configured(view.tracker))
                        .on_click(cx.listener(|this, _, window, cx| this.open_create_issue(window, cx))),
                ),
        );
    let configured = integrations::get(cx).configured(view.tracker);
    let body = if !configured {
        let (what, fix) = match view.tracker {
            TrackerKind::Linear => ("Connect Linear", "Paste a personal API key from Linear › Settings › Security & access."),
            _ => ("Connect Jira", "Add your Jira site, email and API token."),
        };
        ui::empty_state(
            Icon::new(IconName::Settings2),
            what,
            format!("{fix} Orbit keeps it in its data folder and never writes it to logs."),
            Some(
                Button::new("forge-open-settings")
                    .label("Open settings…")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::OpenSettings), cx))
                    .into_any_element(),
            ),
            cx,
        )
        .into_any_element()
    } else {
        match (&view.issues.value, &view.issues.error) {
            (None, Some(error)) => ui::empty_state(
                Icon::new(IconName::CircleAlert),
                format!("Couldn’t load {} issues", view.tracker.label()),
                error.clone(),
                Some(
                    Button::new("forge-issues-retry")
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label("Try again")
                        .on_click(cx.listener(|this, _, _, cx| this.load_issues(true, cx)))
                        .into_any_element(),
                ),
                cx,
            )
            .into_any_element(),
            (None, None) => list::skeleton(cx).into_any_element(),
            (Some(list), _) if list.items.is_empty() => {
                let searching = !view.query.read(cx).value().trim().is_empty();
                let (title, help) = match (searching, view.tracker.is_forge()) {
                    (true, _) => ("No matching issues", "Try other words, or clear the search."),
                    (false, true) => ("No open issues", "Search to include closed ones."),
                    (false, false) => ("Nothing assigned to you", "Search to find any issue."),
                };
                ui::empty_state(Icon::new(IconName::CircleCheck), title, help, None, cx).into_any_element()
            }
            (Some(list), _) => uniform_list("forge-issue-rows", list.items.len(), cx.processor(ForgeView::render_issue_rows))
                .track_scroll(&view.scroll)
                .flex_1()
                .into_any_element(),
        }
    };
    let more = view.issues.value.as_ref().is_some_and(|l| l.more).then(|| {
        h_flex().flex_none().px_3().py_1().justify_center().child(
            Button::new("forge-issues-more")
                .xsmall()
                .ghost()
                .label("Load more issues")
                .loading(view.issues.loading)
                .on_click(cx.listener(|this, _, _, cx| {
                    let shown = this.issues.value.as_ref().map_or(0, |l| l.items.len() as u32);
                    this.issue_query.limit = shown.max(50) + 50;
                    this.load_issues(false, cx);
                })),
        )
    });
    let list_panel = v_flex().size_full().child(head).child(body).children(more);
    let detail = render_detail(view, window, cx);
    list::split(view, "forge-issues", list_panel, detail, cx)
}

impl ForgeView {
    fn render_issue_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let now = now_ms();
        let Some(list) = &self.issues.value else { return Vec::new() };
        list.items[range.start.min(list.items.len())..range.end.min(list.items.len())]
            .iter()
            .map(|issue| {
                let key = issue.key.clone();
                let selected = self.selected_issue.as_ref() == Some(&issue.key);
                let mut meta = vec![issue.key.clone()];
                if !issue.status.is_empty() && !issue.tracker.is_forge() {
                    meta.push(issue.status.clone());
                }
                meta.push(format::relative_time(issue.updated_ms, now));
                // px_1 here and px_2 on the row land on the toolbar's
                // 12-pixel spine, as the pull request rows do.
                div()
                    .px_1()
                    .py_0p5()
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("forge-issue-{key}")))
                            .w_full()
                            .px_2()
                            .py_1p5()
                            .gap_2()
                            .items_start()
                            .rounded(theme.radius)
                            .cursor_default()
                            .when(selected, |el| el.bg(theme.list_active))
                            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
                            .on_click(cx.listener(move |this, _, _, cx| this.select_issue(key.clone(), cx)))
                            .child(div().pt_0p5().child(glyph::issue(issue.state, cx)))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_sm()
                                            .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                                            .child(issue.title.clone()),
                                    )
                                    .child(div().truncate().text_xs().text_color(theme.muted_foreground).child(meta.join(" · "))),
                            ),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

pub(super) fn render_detail(view: &mut ForgeView, _: &mut Window, cx: &mut Context<ForgeView>) -> AnyElement {
    let Some(detail) = view.issue.value.clone() else {
        return match (&view.issue.error, &view.selected_issue) {
            (Some(error), key) => ui::empty_state(
                Icon::new(IconName::CircleAlert),
                key.as_ref().map(|k| format!("Couldn’t load {k}")).unwrap_or_else(|| "Couldn’t load the issue".to_owned()),
                error.clone(),
                Some(
                    Button::new("forge-issue-retry")
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label("Try again")
                        .on_click(cx.listener(|this, _, _, cx| this.load_issue(true, cx)))
                        .into_any_element(),
                ),
                cx,
            )
            .into_any_element(),
            (None, Some(_)) => list::skeleton(cx).into_any_element(),
            (None, None) => div().into_any_element(),
        };
    };
    let theme = cx.theme().clone();
    let issue = &detail.issue;
    let now = now_ms();
    let url = issue.url.clone();
    let has_project = view.project.is_some();
    let mut facts = vec![issue.key.clone()];
    if !issue.status.is_empty() {
        facts.push(issue.status.clone());
    }
    if !issue.author.is_empty() {
        facts.push(format!("opened by {}", issue.author));
    }
    facts.push(match &issue.assignee {
        Some(a) => format!("assigned to {a}"),
        None => "unassigned".into(),
    });
    facts.push(format!("updated {}", format::relative_time(issue.updated_ms, now)));
    let branch_hint = issue.branch.clone().unwrap_or_else(|| orbit_core::forge::prompt::issue_branch(issue));
    let key_slug = issue.key.clone();
    let all_comments: Vec<Comment> = view.older_comments.iter().chain(detail.comments.iter()).cloned().collect();
    let comment_count = all_comments.len();
    let comments: Vec<Div> = all_comments.iter().enumerate().map(|(i, c)| {
        let controls = super::talk::comment_controls(view, super::edit::Subject::Issue, c, cx);
        v_flex()
            .gap_1p5()
            .child(
                h_flex()
                    .gap_1p5()
                    .text_sm()
                    .child(div().font_weight(FontWeight::MEDIUM).child(c.author.clone()))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(format::relative_time(c.created_ms, now))),
            )
            .when(c.internal, |el| el.child(Tag::warning().small().child("Internal note")))
            .child(TextView::markdown(SharedString::from(format!("forge-issue-{key_slug}-c{i}")), c.body.clone()).selectable(true))
            .children(controls)
    }).collect();
    let busy = view.busy;
    let open = issue.state != IssueState::Closed;
    let editable = true;
    let transitions = detail.transitions.clone();
    let service_desk = detail.service_desk;
    let toolbar = editable.then(|| {
        let handle = cx.weak_entity();
        super::edit::toolbar(view, super::edit::Subject::Issue, cx)
            .when(service_desk, |el| {
                el.child(
                    Button::new("forge-issue-note")
                        .small()
                        .ghost()
                        .icon(crate::assets::Lucide::Lock)
                        .label("Internal note…")
                        .tooltip("A comment only your team sees; Comment replies to the customer")
                        .disabled(busy.is_some())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_text(super::edit::Subject::Issue, super::talk::TextKind::InternalNote, String::new(), window, cx)
                        })),
                )
            })
            .child(div().flex_1())
            .when(!transitions.is_empty(), |el| {
                el.child(
                    Button::new("forge-issue-move")
                        .small()
                        .ghost()
                        .label("Move to")
                        .dropdown_caret(true)
                        .disabled(busy.is_some())
                        .dropdown_menu(move |mut menu, _, _| {
                            for to in &transitions {
                                let (handle, to) = (handle.clone(), to.clone());
                                menu = menu.item(PopupMenuItem::new(to.clone()).on_click(move |_, window, cx| {
                                    let edit = super::edit::Edit::Issue(IssueEdit::Transition { to: to.clone() });
                                    let _ = handle.update(cx, |this, cx| this.send_edit(super::edit::Subject::Issue, "state", edit, window, cx));
                                }));
                            }
                            menu
                        }),
                )
            })
            .child(
            Button::new("forge-issue-state")
                .small()
                .ghost()
                .icon(if open { IconName::CircleX } else { IconName::CircleCheck })
                .label(if open { "Close issue" } else { "Reopen" })
                .loading(busy == Some("state"))
                .disabled(busy.is_some())
                .on_click(cx.listener(move |this, _, window, cx| {
                    let edit = if open { IssueEdit::Close } else { IssueEdit::Reopen };
                    this.send_edit(super::edit::Subject::Issue, "state", super::edit::Edit::Issue(edit), window, cx)
                })),
        )
    });
    let tasks = if editable { super::edit::task_list(view, super::edit::Subject::Issue, &detail.body, cx) } else { None };
    let runs = crate::workflows::runs_section(&view.app.read(cx).state().workflow_runs, &issue.url, view.run_opener(cx), cx);
    v_flex()
        .id(SharedString::from(format!("forge-issue-detail-{}", issue.key)))
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .w_full()
                .max_w(rems(60.))
                .px_6()
                .py_5()
                .gap_6()
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(issue.title.clone()))
                        .child(div().text_sm().text_color(theme.muted_foreground).child(facts.join(" · ")))
                        .when(!issue.labels.is_empty(), |el| {
                            el.child(h_flex().gap_1().flex_wrap().children(issue.labels.iter().map(|l| Tag::secondary().small().child(l.clone()))))
                        }),
                )
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            Button::new("forge-start-thread")
                                .primary()
                                .small()
                                .icon(IconName::Plus)
                                .label("Start a thread")
                                .tooltip("Send the issue to a new agent thread as its first message")
                                .loading(busy == Some("start"))
                                .disabled(busy.is_some() || !has_project)
                                .on_click(cx.listener(|this, _, window, cx| this.start_from_issue(window, cx))),
                        )
                        .child(
                            Checkbox::new("forge-start-worktree")
                                .label("On a new worktree")
                                .checked(view.on_worktree)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.on_worktree = *checked;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .when(view.on_worktree, |el| el.child(branch_hint)),
                        )
                        .child(
                            // Focus comes back here when the picker closes.
                            div().track_focus(&view.link_trigger).child(
                                Button::new("forge-link-thread")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(crate::assets::Lucide::Link))
                                    .label("Link to thread…")
                                    .tooltip("Add the issue to the links of a thread already working on it")
                                    .disabled(detail.issue.url.is_empty())
                                    .on_click(cx.listener(|this, _, window, cx| this.link_issue_to_thread(window, cx))),
                            ),
                        )
                        .child(
                            Button::new("forge-open-issue")
                                .ghost()
                                .small()
                                .icon(IconName::ExternalLink)
                                .label(format!("Open in {}", issue.tracker.label()))
                                .on_click(move |_, _, cx| ForgeView::open_url(&url, cx)),
                        ),
                )
                .children(toolbar)
                // Every section on the page has the pull request page's
                // header: its title on a hairline rule, any count after it.
                .child(v_flex().gap_2().child(super::section("Description", None, cx)).child(if detail.body.trim().is_empty() {
                    div().text_sm().text_color(theme.muted_foreground).child("No description.").into_any_element()
                } else {
                    TextView::markdown(SharedString::from(format!("forge-issue-body-{}", issue.key)), detail.body.clone())
                        .selectable(true)
                        .into_any_element()
                }))
                .children(tasks)
                .children(linked_section(&detail, cx))
                .children(history_section(&detail, cx))
                .children(runs)
                .when(!detail.comments.is_empty(), |el| {
                    el.child(
                        v_flex()
                            .gap_4()
                            .child(super::section(
                                "Comments",
                                Some(format!("{comment_count}{}", if detail.more_comments { "+" } else { "" })),
                                cx,
                            ))
                            .when(detail.more_comments, |el| {
                                el.child(
                                    h_flex().child(
                                        Button::new("forge-older-comments")
                                            .xsmall()
                                            .ghost()
                                            .label("Show older comments")
                                            .on_click(cx.listener(|this, _, _, cx| this.load_older_comments(cx))),
                                    ),
                                )
                            })
                            .children(comments),
                    )
                }),
        )
        .into_any_element()
}

/// What happened to the issue, newest first.
fn history_section(detail: &IssueDetail, cx: &App) -> Option<Div> {
    if detail.events.is_empty() {
        return None;
    }
    let theme = cx.theme();
    let now = now_ms();
    let events = detail.events.iter().rev().take(20).map(|e| {
        let what = match e.kind {
            IssueEventKind::Labeled => format!("added the label {}", e.subject),
            IssueEventKind::Unlabeled => format!("removed the label {}", e.subject),
            IssueEventKind::Assigned => format!("assigned {}", e.subject),
            IssueEventKind::Unassigned => format!("unassigned {}", e.subject),
            IssueEventKind::Renamed => format!("renamed it to “{}”", e.subject),
            IssueEventKind::Referenced => format!("referenced it in {}", e.subject),
            IssueEventKind::Closed => "closed it".to_owned(),
            IssueEventKind::Reopened => "reopened it".to_owned(),
            IssueEventKind::Moved => format!("moved it to {}", e.subject),
            IssueEventKind::Other => e.subject.clone(),
        };
        // The rows' inset matches the linked pull requests' and the
        // checks', so their text starts on one line under the rule.
        h_flex()
            .min_w_0()
            .px_2()
            .py_0p5()
            .gap_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(if e.actor.is_empty() { "Someone".to_owned() } else { e.actor.clone() }))
            .child(div().min_w_0().truncate().child(what))
            .when(e.at_ms > 0, |el| el.child(div().flex_none().child(format!("· {}", format::relative_time(e.at_ms, now)))))
    });
    Some(v_flex().gap_1().child(super::section("History", None, cx)).children(events))
}

/// The pull requests that mention the issue (or close it).
fn linked_section(detail: &IssueDetail, cx: &App) -> Option<Div> {
    if detail.linked.is_empty() {
        return None;
    }
    let theme = cx.theme();
    let linked = detail.linked.iter().map(|l| {
        let url = l.url.clone();
        h_flex()
            .id(SharedString::from(format!("issue-linked-{}", l.number)))
            .gap_2()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .text_sm()
            // The icon in the pull request's state color, as in the list.
            .child(
                Icon::new(if l.state == PrState::Merged { crate::assets::Lucide::GitMerge } else { crate::assets::Lucide::GitPullRequest })
                    .xsmall()
                    .text_color(glyph::pr_state_color(l.state, cx)),
            )
            .child(div().flex_1().min_w_0().truncate().child(format!("#{} {}", l.number, l.title)))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if l.closes { format!("{} · closes it", l.state.label()) } else { l.state.label().to_owned() }),
            )
            .on_click(move |_, _, cx| ForgeView::open_url(&url, cx))
    });
    Some(v_flex().gap_1().child(super::section("Linked pull requests", Some(detail.linked.len().to_string()), cx)).children(linked))
}
