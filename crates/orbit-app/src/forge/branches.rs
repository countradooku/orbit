//! The branch selector on the thread header: the checkout's branch is a
//! button; it opens a searchable list of local and remote branches (the
//! current and default ones first, then by last commit) to switch to, and
//! creates a branch from what is typed when nothing matches.
//!
//! A branch checked out in another worktree can't be switched to here; it
//! says so instead of failing. One picker per thread, kept in a registry,
//! so the header stays a plain render.

use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;

#[derive(Default)]
struct Registry(HashMap<ThreadId, Entity<BranchPicker>>);

impl Global for Registry {}

pub struct BranchPicker {
    app: Entity<AppState>,
    thread: ThreadId,
    search: Entity<InputState>,
    branches: Option<Result<Vec<BranchInfo>, String>>,
    open: bool,
    busy: bool,
    _subscription: Subscription,
}

/// The thread's picker, made on first use.
fn picker(app: &Entity<AppState>, thread: ThreadId, window: &mut Window, cx: &mut App) -> Entity<BranchPicker> {
    if let Some(existing) = cx.try_global::<Registry>().and_then(|r| r.0.get(&thread)) {
        return existing.clone();
    }
    let entity = cx.new(|cx| {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find or create a branch"));
        let subscription = cx.subscribe_in(&search, window, |this: &mut BranchPicker, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => this.pick_first(window, cx),
            _ => {}
        });
        BranchPicker { app: app.clone(), thread, search, branches: None, open: false, busy: false, _subscription: subscription }
    });
    cx.default_global::<Registry>().0.insert(thread, entity.clone());
    entity
}

/// Opens the thread's picker (debug builds open it for screenshots).
pub fn open(app: &Entity<AppState>, thread: ThreadId, window: &mut Window, cx: &mut App) {
    let entity = picker(app, thread, window, cx);
    entity.update(cx, |p, cx| p.set_open(true, window, cx));
    window.refresh();
}

/// The header's branch control: `badge` (the branch and its counts) as a
/// button that opens the picker; `spoken` is the badge in words, its name.
pub fn control(app: &Entity<AppState>, thread: ThreadId, badge: impl IntoElement, spoken: String, cx: &App) -> AnyElement {
    let open = cx.try_global::<Registry>().and_then(|r| r.0.get(&thread)).is_some_and(|p| p.read(cx).open);
    let (on_change, content) = (app.clone(), app.clone());
    Popover::new(("branch-picker", thread.0))
        .anchor(Anchor::TopLeft)
        .open(open)
        .on_open_change(move |open, window, cx| {
            let entity = picker(&on_change, thread, window, cx);
            entity.update(cx, |p, cx| p.set_open(*open, window, cx));
        })
        .trigger(
            Button::new(("branch-picker-trigger", thread.0))
                .ghost()
                .xsmall()
                .compact()
                .accessibility_label(spoken)
                .tooltip("Switch or create a branch")
                .child(badge),
        )
        .content(move |_, window, cx| picker(&content, thread, window, cx))
        .into_any_element()
}

impl BranchPicker {
    fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.open == open {
            return;
        }
        self.open = open;
        if open {
            self.search.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
            self.load(cx);
        }
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let thread = self.thread;
        let task = self.app.update(cx, |app, cx| app.call(Command::Git(GitCommand::Branches { thread }), cx));
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(Reply::Git(GitReply::Branches(list))) => Ok(list),
                Ok(_) => Err("Unexpected reply.".to_owned()),
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| {
                this.branches = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    fn pick_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let Some(Ok(list)) = &self.branches else { return };
        let matches = filter(list, &query);
        match matches.first() {
            Some(b) if b.worktree.is_none() && !b.current => {
                let name = b.name.clone();
                self.switch(name, false, window, cx);
            }
            None if !query.is_empty() => self.switch(query, true, window, cx),
            _ => {}
        }
    }

    fn switch(&mut self, branch: String, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        let thread = self.thread;
        let command = Command::Git(GitCommand::Switch { thread, branch: branch.clone(), create, from: None });
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        this.open = false;
                        this.app.update(cx, |_, cx| cx.emit(crate::app_state::AppEvent::Workspace(thread)));
                    }
                    Err(message) => window.push_notification(
                        crate::notify::error(message).title(if create { "Couldn’t create the branch" } else { "Couldn’t switch the branch" }),
                        cx,
                    ),
                }
                window.refresh();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// Branches whose name contains every word of `query`, in list order.
pub fn filter<'a>(list: &'a [BranchInfo], query: &str) -> Vec<&'a BranchInfo> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    list.iter().filter(|b| words.iter().all(|w| b.name.to_lowercase().contains(w))).collect()
}

/// Whether `query` names a branch that doesn't exist yet (so it can be
/// created).
pub fn can_create(list: &[BranchInfo], query: &str) -> bool {
    let q = query.trim();
    !q.is_empty() && !q.contains(char::is_whitespace) && !list.iter().any(|b| b.name == q || b.name.ends_with(&format!("/{q}")) && b.remote)
}

impl Render for BranchPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let query = self.query(cx);
        let now = now_ms();
        let body: AnyElement = match &self.branches {
            None => h_flex().p_3().justify_center().child(Spinner::new().small()).into_any_element(),
            Some(Err(message)) => div().p_3().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(message.clone()).into_any_element(),
            Some(Ok(list)) => {
                let matches = filter(list, &query);
                let current = list.iter().find(|b| b.current).map(|b| b.name.clone()).unwrap_or_else(|| "HEAD".into());
                let mut rows = v_flex().gap_0p5();
                let mut shown_remote = false;
                for b in matches.iter().take(200) {
                    if b.remote && !shown_remote {
                        shown_remote = true;
                        rows = rows.child(div().px_2().pt_2().pb_1().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child("Remote"));
                    }
                    let elsewhere = b.worktree.is_some();
                    let name = b.name.clone();
                    let badge = |text: &'static str| {
                        div().px_1().rounded(theme.radius).bg(theme.muted).text_xs().text_color(theme.muted_foreground).child(text)
                    };
                    let row = h_flex()
                        .id(SharedString::from(format!("branch-{}", b.name)))
                        .px_2()
                        .py_1()
                        .gap_2()
                        .rounded(theme.radius)
                        .cursor_default()
                        .when(b.current, |el| el.bg(theme.accent))
                        .when(!b.current && !elsewhere, |el| {
                            el.hover(|s| s.bg(theme.muted)).on_click(cx.listener(move |this, _, window, cx| this.switch(name.clone(), false, window, cx)))
                        })
                        .child(
                            h_flex().size_4().flex_none().justify_center().child(if b.current {
                                Icon::new(IconName::Check).xsmall().text_color(theme.primary)
                            } else {
                                Icon::new(Lucide::GitBranch).xsmall().text_color(theme.muted_foreground)
                            }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_family(theme.mono_font_family.clone())
                                .when(elsewhere, |el| el.text_color(theme.muted_foreground))
                                .child(b.name.clone()),
                        )
                        .when(b.default, |el| el.child(badge("default")))
                        .when(elsewhere, |el| el.child(badge("checked out")))
                        .when(b.updated_ms > 0, |el| {
                            el.child(
                                div()
                                    .w(rems(2.5))
                                    .flex_none()
                                    .text_right()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(crate::format::relative_time(b.updated_ms, now)),
                            )
                        });
                    let row = match &b.worktree {
                        Some(path) => {
                            let tip = format!("Checked out in {path}. A branch can be checked out in one place at a time.");
                            row.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)).into_any_element()
                        }
                        None => row.into_any_element(),
                    };
                    rows = rows.child(row);
                }
                if can_create(list, &query) {
                    let name = query.clone();
                    rows = rows.child(
                        h_flex()
                            .id("branch-create")
                            .px_2()
                            .py_1()
                            .gap_2()
                            .rounded(theme.radius)
                            .cursor_default()
                            .when(matches.is_empty(), |el| el.bg(theme.accent))
                            .hover(|s| s.bg(theme.muted))
                            .on_click(cx.listener(move |this, _, window, cx| this.switch(name.clone(), true, window, cx)))
                            .child(h_flex().size_4().flex_none().justify_center().child(Icon::new(IconName::Plus).xsmall()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(format!("Create {query} from {current}")),
                            ),
                    );
                } else if matches.is_empty() {
                    rows = rows.child(div().px_2().py_2().text_sm().text_color(theme.muted_foreground).child(format!("No branches match “{query}”")));
                }
                div().id("branch-list").max_h(rems(20.)).overflow_y_scroll().child(rows).into_any_element()
            }
        };
        v_flex()
            .w(rems(22.))
            .gap_1()
            .child(
                Input::new(&self.search)
                    .small()
                    .prefix(Icon::new(IconName::Search).xsmall().text_color(theme.muted_foreground))
                    .when(self.busy, |input| input.suffix(Spinner::new().xsmall())),
            )
            .child(body)
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Uncommitted changes come along when you switch."),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{can_create, filter};
    use orbit_proto::*;

    fn b(name: &str, remote: bool) -> BranchInfo {
        BranchInfo { name: name.into(), remote, ..Default::default() }
    }

    #[test]
    fn search_matches_words_and_offers_new_names() {
        let list = vec![b("main", false), b("orbit/stream", false), b("origin/orbit/lexer", true)];
        assert_eq!(filter(&list, "orb str").iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["orbit/stream"]);
        assert_eq!(filter(&list, "").len(), 3);
        assert!(can_create(&list, "fix-parser"));
        assert!(!can_create(&list, "main"), "exists");
        assert!(!can_create(&list, "orbit/lexer"), "exists on the remote: switch to it instead");
        assert!(!can_create(&list, "two words"));
        assert!(!can_create(&list, ""));
    }
}
