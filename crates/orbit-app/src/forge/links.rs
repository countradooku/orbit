//! The thread's linked pull requests and issues, from the header.
//!
//! The thread record carries its links (`Thread::links`); opening the panel
//! asks the engine for their current state, which also finds the pull
//! request for the thread's branch. Each pull request can be watched (the
//! agent hears about failing checks, review comments and conflicts), opened
//! on its host, or unlinked, unless it is the pull request of the branch
//! the thread is on (that one follows the branch); another one is linked by
//! its number or address.

use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::glyph;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

#[derive(Default)]
struct Registry(HashMap<ThreadId, Entity<LinksPanel>>);

impl Global for Registry {}

pub struct LinksPanel {
    app: Entity<AppState>,
    thread: ThreadId,
    input: Entity<InputState>,
    states: Option<Result<Vec<LinkState>, String>>,
    open: bool,
    busy: bool,
    _subscription: Subscription,
}

fn panel(app: &Entity<AppState>, thread: ThreadId, window: &mut Window, cx: &mut App) -> Entity<LinksPanel> {
    if let Some(existing) = cx.try_global::<Registry>().and_then(|r| r.0.get(&thread)) {
        return existing.clone();
    }
    let entity = cx.new(|cx| {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("#12 or the pull request’s address"));
        let subscription = cx.subscribe_in(&input, window, |this: &mut LinksPanel, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.link(window, cx);
            }
        });
        LinksPanel { app: app.clone(), thread, input, states: None, open: false, busy: false, _subscription: subscription }
    });
    cx.default_global::<Registry>().0.insert(thread, entity.clone());
    entity
}

/// Opens the panel: the header button's popover while the thread has
/// links (the button shows then), otherwise a dialog with the same panel,
/// for linking the first one (More › Link a pull request…, the palette).
pub fn open(app: &Entity<AppState>, thread: ThreadId, window: &mut Window, cx: &mut App) {
    let entity = panel(app, thread, window, cx);
    if has_links(app, thread, cx) {
        entity.update(cx, |p, cx| p.set_open(true, window, cx));
        window.refresh();
        return;
    }
    entity.update(cx, |p, cx| p.load(ForgeCommand::Links { thread, refresh: false }, None, window, cx));
    let width = window.rem_size() * 28.;
    crate::ui::open_dialog(window, cx, move |dialog, _, _| dialog.title("Link a pull request").w(width).child(entity.clone()));
}

/// Whether the thread has links, so the header shows their button.
fn has_links(app: &Entity<AppState>, thread: ThreadId, cx: &App) -> bool {
    app.read(cx).state().threads.get(&thread).is_some_and(|t| !t.links.is_empty())
}

/// Whether linking the first pull request or issue is offered (in More):
/// a project thread without links, whose header has no links button yet.
pub fn offers_first_link(app: &Entity<AppState>, thread: ThreadId, cx: &App) -> bool {
    app.read(cx).state().threads.get(&thread).is_some_and(|t| t.project.is_some() && t.links.is_empty())
}

/// The header button, with the number of links; `None` while the thread
/// has none (More offers linking the first, see [`offers_first_link`]).
pub fn button(app: &Entity<AppState>, thread: ThreadId, cx: &App) -> Option<AnyElement> {
    let record = app.read(cx).state().threads.get(&thread)?;
    if record.links.is_empty() {
        return None;
    }
    let count = record.links.len();
    let open = cx.try_global::<Registry>().and_then(|r| r.0.get(&thread)).is_some_and(|p| p.read(cx).open);
    let (on_change, content) = (app.clone(), app.clone());
    let trigger = Button::new(("links-trigger", thread.0))
        .ghost()
        .small()
        .icon(Icon::new(Lucide::Link))
        .label(count.to_string())
        .tooltip("Linked pull requests and issues");
    Some(
        Popover::new(("links", thread.0))
            .anchor(gpui_kit::Anchor::TopRight)
            .open(open)
            .on_open_change(move |open, window, cx| {
                let entity = panel(&on_change, thread, window, cx);
                entity.update(cx, |p, cx| p.set_open(*open, window, cx));
            })
            .trigger(trigger)
            .content(move |_, window, cx| panel(&content, thread, window, cx))
            .into_any_element(),
    )
}

impl LinksPanel {
    fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.open != open {
            self.open = open;
            if open {
                self.load(ForgeCommand::Links { thread: self.thread, refresh: false }, None, window, cx);
            }
            cx.notify();
        }
    }

    /// Sends a link command; its reply is the new list.
    fn load(&mut self, command: ForgeCommand, failed: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        let task = self.app.update(cx, |app, cx| app.call(Command::Forge(command), cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = match task.await {
                Ok(Reply::Forge(ForgeReply::Links(states))) => Ok(states),
                Ok(_) => Err("Unexpected reply.".to_owned()),
                Err(e) => Err(e),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match (result, failed) {
                    (Ok(states), _) => this.states = Some(Ok(states)),
                    // A failed change keeps the list; a failed read shows why.
                    (Err(message), Some(title)) => window.push_notification(crate::notify::error(message).title(title), cx),
                    (Err(message), None) => this.states = Some(Err(message)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.input.read(cx).value().trim().to_owned();
        if target.is_empty() || self.busy {
            return;
        }
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.load(ForgeCommand::Link { thread: self.thread, target }, Some("Couldn’t link it"), window, cx);
    }

    fn render_row(&self, ix: usize, state: &LinkState, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let link = &state.link;
        let id = ix as u64;
        let glyph: AnyElement = match (&state.pr, link.kind) {
            (Some(pr), _) => glyph::pull_request(("link-glyph", id), pr, cx).into_any_element(),
            (None, LinkKind::PullRequest) => Icon::new(Lucide::GitPullRequest).xsmall().text_color(theme.muted_foreground).into_any_element(),
            (None, LinkKind::Issue) => Icon::new(Lucide::CircleDot).xsmall().text_color(theme.muted_foreground).into_any_element(),
        };
        let meta = describe(state);
        let open = state.pr.as_ref().is_some_and(|p| p.state.is_open());
        let (url, watched) = (link.url.clone(), state.watched);
        let branch = crate::review::branch::current_branch(self.app.read(cx), self.thread);
        let pinned = follows_branch(state, branch.as_deref());
        let title = if link.title.is_empty() { link.url.clone() } else { link.title.clone() };
        let watch_url = url.clone();
        let menu_url = url.clone();
        let view = cx.weak_entity();
        h_flex()
            .id(("link-row", id))
            .px_2()
            .py_1p5()
            .gap_2()
            .items_start()
            .rounded(theme.radius)
            .hover(|s| s.bg(theme.muted))
            .child(div().pt_0p5().child(h_flex().size_4().flex_none().justify_center().child(glyph)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_sm()
                            .child(div().flex_none().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(link.key.clone()))
                            .child(div().min_w_0().truncate().child(title)),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(meta)),
            )
            .when(link.kind == LinkKind::PullRequest, |el| {
                el.child(
                    Button::new(("link-watch", id))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(if watched { Lucide::BellRing } else { Lucide::Bell }))
                        .selected(watched)
                        .disabled(!open && !watched)
                        .named_tooltip(if watched {
                            "Watching: the agent hears about failing checks, review comments and conflicts"
                        } else {
                            "Watch: tell the agent when checks fail, reviewers comment or it conflicts"
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let command = ForgeCommand::Watch { thread: this.thread, url: watch_url.clone(), watch: !watched };
                            this.load(command, Some("Couldn’t change the watch"), window, cx);
                        })),
                )
            })
            .child(Button::new(("link-menu", id)).ghost().xsmall().icon(IconName::Ellipsis).named_tooltip("Link actions").dropdown_menu(move |menu, _, _| {
                let (open_url, copy_url, unlink_url) = (menu_url.clone(), menu_url.clone(), menu_url.clone());
                let view = view.clone();
                menu.min_w(px(200.))
                    .item(PopupMenuItem::new("Open in browser").icon(IconName::ExternalLink).on_click(move |_, _, cx| {
                        super::ForgeView::open_url(&open_url, cx);
                    }))
                    .item(PopupMenuItem::new("Copy address").icon(IconName::Copy).on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()));
                    }))
                    .separator()
                    .item(PopupMenuItem::new(if pinned { "Unlink (follows the branch)" } else { "Unlink" }).disabled(pinned).on_click(
                        move |_, window, cx| {
                            let url = unlink_url.clone();
                            let _ = view.update(cx, |this, cx| {
                                this.load(ForgeCommand::Unlink { thread: this.thread, url }, Some("Couldn’t unlink it"), window, cx)
                            });
                        },
                    ))
            }))
            .into_any_element()
    }
}

/// The link is the pull request for the branch the thread is on, found
/// rather than made by hand: unlinking it wouldn't last, as it is found
/// again. Pull requests the agent opened for other branches can go.
pub fn follows_branch(state: &LinkState, branch: Option<&str>) -> bool {
    !state.link.manual
        && state.link.kind == LinkKind::PullRequest
        && state.pr.as_ref().is_some_and(|pr| branch.is_some_and(|b| pr.head == b))
}

/// The second line of a link: its state and checks, and how it was linked.
pub fn describe(state: &LinkState) -> String {
    let mut parts = Vec::new();
    match &state.pr {
        Some(pr) => {
            parts.push(pr.state.label().to_owned());
            if pr.state.is_open() {
                let c = pr.checks;
                match c.overall() {
                    Some(CheckState::Failed) => parts.push(format!("{} failing", c.failed)),
                    Some(CheckState::Running) => parts.push("checks running".into()),
                    Some(CheckState::Passed) => parts.push("checks passed".into()),
                    _ => {}
                }
                match pr.review {
                    ReviewDecision::Approved => parts.push("approved".into()),
                    ReviewDecision::ChangesRequested => parts.push("changes requested".into()),
                    _ => {}
                }
            }
        }
        None if state.link.kind == LinkKind::Issue => parts.push("Issue".into()),
        None => {}
    }
    parts.push(if state.link.manual { "linked by you".into() } else { "found".into() });
    if state.watched {
        parts.push("watched".into());
    }
    let mut text = parts.join(" · ");
    if let Some(first) = text.get(..1) {
        text = first.to_uppercase() + &text[1..];
    }
    text
}

impl Render for LinksPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body: AnyElement = match &self.states {
            None => h_flex().p_3().justify_center().child(Spinner::new().small()).into_any_element(),
            Some(Err(message)) => div().p_3().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(message.clone()).into_any_element(),
            Some(Ok(states)) if states.is_empty() => div()
                .px_2()
                .py_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .whitespace_normal()
                .child("Nothing linked yet. The pull request for this thread’s branch shows here once it exists, and so do ones the agent opens.")
                .into_any_element(),
            Some(Ok(states)) => {
                let states = states.clone();
                let rows: Vec<AnyElement> = states.iter().enumerate().map(|(ix, s)| self.render_row(ix, s, cx)).collect();
                div().id("link-rows").max_h(rems(22.)).overflow_y_scroll().child(v_flex().gap_0p5().children(rows)).into_any_element()
            }
        };
        // In the popover the panel names itself; in the dialog (no links
        // yet) the dialog's title does.
        v_flex()
            .w(rems(26.))
            .max_w_full()
            .gap_2()
            .when(self.open, |el| {
                el.child(
                    h_flex()
                        .px_2()
                        .pt_1()
                        .gap_2()
                        .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child("Linked"))
                        .when(self.busy, |el| el.child(Spinner::new().xsmall())),
                )
            })
            .child(body)
            .child(
                h_flex()
                    .px_2()
                    .pt_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(div().flex_1().child(Input::new(&self.input).small()))
                    .child(
                        Button::new("link-add")
                            .small()
                            .outline()
                            .label("Link")
                            .loading(self.busy)
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.link(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{describe, follows_branch};
    use orbit_proto::*;

    #[test]
    fn only_the_branch_pull_request_stays_linked() {
        let pr = |head: &str| Some(PullRequest { head: head.into(), ..Default::default() });
        let found = |head: &str| LinkState { link: ThreadLink::default(), pr: pr(head), watched: false };
        assert!(follows_branch(&found("orbit/stream"), Some("orbit/stream")));
        assert!(!follows_branch(&found("orbit/other"), Some("orbit/stream")), "the agent opened it for another branch");
        assert!(!follows_branch(&LinkState { pr: None, ..found("x") }, Some("x")), "unknown: let it go");
        let by_hand = LinkState { link: ThreadLink { manual: true, ..Default::default() }, ..found("orbit/stream") };
        assert!(!follows_branch(&by_hand, Some("orbit/stream")));
    }

    #[test]
    fn a_link_says_its_state_and_how_it_came() {
        let pr = PullRequest { state: PrState::Open, checks: ChecksSummary { failed: 2, passed: 1, ..Default::default() }, review: ReviewDecision::Approved, ..Default::default() };
        let state = LinkState { link: ThreadLink::default(), pr: Some(pr), watched: true };
        assert_eq!(describe(&state), "Open · 2 failing · approved · found · watched");
        let issue = LinkState { link: ThreadLink { kind: LinkKind::Issue, manual: true, ..Default::default() }, pr: None, watched: false };
        assert_eq!(describe(&issue), "Issue · linked by you");
        let merged = LinkState { link: ThreadLink { manual: true, ..Default::default() }, pr: Some(PullRequest { state: PrState::Merged, ..Default::default() }), watched: false };
        assert_eq!(describe(&merged), "Merged · linked by you");
    }
}
