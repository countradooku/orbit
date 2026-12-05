//! A pull request: what it is, whether it can merge, and two tabs: the
//! overview (checks with their logs, the description and the conversation)
//! and the code (see [`super::code`]), with the actions that move it on.

use gpui_kit::component::button::{Button, ButtonVariants as _, DropdownButton};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::{ForgeView, PrTab, check_key, glyph};
use crate::assets::Lucide;
use crate::{format, ui};
use crate::ui::NamedTooltip as _;

pub fn render(view: &mut ForgeView, window: &mut Window, cx: &mut Context<ForgeView>) -> AnyElement {
    let Some(detail) = view.pr.value.clone() else {
        let sigil = view.forge_kind().review_sigil();
        return match (&view.pr.error, view.selected_pr) {
            (Some(error), number) => ui::empty_state(
                Icon::new(IconName::CircleAlert),
                match number {
                    Some(n) => format!("Couldn’t load {sigil}{n}"),
                    None => format!("Couldn’t load the {}", view.forge_kind().review_noun()),
                },
                error.clone(),
                Some(
                    Button::new("forge-pr-retry")
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label("Try again")
                        .on_click(cx.listener(|this, _, _, cx| this.load_pr(true, cx)))
                        .into_any_element(),
                ),
                cx,
            )
            .into_any_element(),
            (None, Some(_)) => skeleton(cx).into_any_element(),
            (None, None) => div().into_any_element(),
        };
    };
    let theme = cx.theme().clone();
    let kind = view.forge_kind();
    let pr = &detail.pr;
    let now = now_ms();
    let number = pr.number;

    let header = v_flex()
        .gap_2()
        .child(
            h_flex()
                .gap_2()
                .items_start()
                .child(div().flex_1().min_w_0().text_lg().font_weight(FontWeight::SEMIBOLD).child(pr.title.clone()))
                // Centered on the title's first line.
                .child(div().flex_none().pt_0p5().child(state_tag(pr.state, cx))),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap_x_1p5()
                .gap_y_1()
                .min_w_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!("{}{}", kind.review_sigil(), number))
                .child("·")
                .child(div().text_color(theme.foreground).child(pr.author.clone()))
                .child("wants to merge")
                .child(branch_chip(&pr.head, cx))
                .child("into")
                .child(branch_chip(&pr.base, cx))
                .child("·")
                .child(format!("updated {}", format::relative_time(pr.updated_ms, now))),
        )
        .when(!pr.labels.is_empty(), |el| {
            el.child(h_flex().gap_1().flex_wrap().children(pr.labels.iter().map(|l| Tag::secondary().small().child(l.clone()))))
        });

    let actions = render_actions(view, &detail, cx);
    let merge_line = merge_status(&detail, cx);
    let files = if detail.changed_files > 0 { format!("Code · {}", detail.changed_files) } else { "Code".to_owned() };
    let tabs = TabBar::new("forge-pr-tabs")
        .underline()
        .small()
        .selected_index(if view.pr_tab == PrTab::Code { 1 } else { 0 })
        .on_click(cx.listener(|this, ix: &usize, _, cx| this.set_pr_tab(if *ix == 1 { PrTab::Code } else { PrTab::Overview }, cx)))
        .child(Tab::new().label("Overview"))
        .child(Tab::new().label(files));
    // What it is, whether it can merge, then what to do about it: the
    // status line informs the buttons under it.
    let top = v_flex().w_full().max_w(rems(60.)).px_6().pt_5().gap_4().child(header).child(merge_line).child(actions).child(tabs);

    if view.pr_tab == PrTab::Code {
        // The diff scrolls on its own, under the header.
        let code = view.code.clone().map(|c| c.into_any_element()).unwrap_or_else(|| super::list::skeleton(cx).into_any_element());
        return v_flex()
            .id(("forge-pr-detail", number))
            .size_full()
            .child(top)
            .child(div().flex_1().min_h_0().px_3().pt_3().child(code))
            .into_any_element();
    }
    let checks = render_checks(view, &detail, cx);
    let runs = crate::workflows::runs_section(&view.app.read(cx).state().workflow_runs, &pr.url, view.run_opener(cx), cx);
    let toolbar = super::edit::toolbar(view, super::edit::Subject::Pr, cx);
    let tasks = super::edit::task_list(view, super::edit::Subject::Pr, &detail.body, cx);
    // An address that named a comment: scroll to it once, and mark it.
    let target = view.reveal.take();
    if let Some(target) = &target {
        view.revealed = Some(target.clone());
    }
    let anchor = target.as_ref().map(|_| ScrollAnchor::for_handle(view.detail_scroll.clone()));
    let conversation = render_conversation(view, &detail, anchor.clone(), cx)
        .children(super::talk::review_threads(view, &detail, cx))
        .child(toolbar)
        .children(super::talk::linked_threads(view, &detail.pr.url, cx));
    let conversation = match tasks {
        Some(tasks) => v_flex().gap_4().child(tasks).child(conversation),
        None => conversation,
    };
    if let Some(anchor) = anchor {
        anchor.scroll_to(window, cx);
        window.on_next_frame(|window, _| window.refresh());
    }
    v_flex()
        .id(("forge-pr-detail", number))
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&view.detail_scroll)
        .child(top)
        .child(v_flex().w_full().max_w(rems(60.)).px_6().pt_5().pb_5().gap_6().child(checks).children(runs).child(conversation))
        .into_any_element()
}

fn state_tag(state: PrState, cx: &App) -> Tag {
    let color = glyph::pr_state_color(state, cx);
    let theme = cx.theme();
    Tag::custom(color.opacity(0.14), color, color.opacity(0.3)).small().child(state.label()).when(state == PrState::Draft, |t| {
        t.text_color(theme.muted_foreground)
    })
}

/// The shape of a pull request while it loads: title, the line under it,
/// the status and the buttons, then the first rows of the overview. Its
/// spine and width match the loaded page, so nothing jumps when it lands.
fn skeleton(cx: &App) -> Div {
    let theme = cx.theme();
    let line = |width: f32| Skeleton::new().h_3().w(relative(width)).bg(theme.muted);
    v_flex()
        .w_full()
        .max_w(rems(60.))
        .px_6()
        .pt_5()
        .gap_4()
        .child(v_flex().gap_2().child(Skeleton::new().h_5().w(relative(0.7))).child(line(0.5)))
        .child(line(0.3))
        .child(h_flex().gap_2().child(Skeleton::new().h_6().w(rems(9.))).child(Skeleton::new().h_6().w(rems(8.))))
        .child(v_flex().pt_5().gap_3().children([0.9, 0.75, 0.85, 0.6].map(line)))
}

fn branch_chip(name: &str, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .max_w_full()
        .truncate()
        .px_1()
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_color(theme.foreground)
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .child(name.to_owned())
}

fn render_actions(view: &ForgeView, detail: &PullRequestDetail, cx: &mut Context<ForgeView>) -> Div {
    let pr = &detail.pr;
    let busy = view.busy;
    let failing = detail.checks.iter().filter(|c| c.state == CheckState::Failed).count();
    let methods: Vec<MergeMethod> =
        if detail.merge_methods.is_empty() { MergeMethod::ALL.to_vec() } else { detail.merge_methods.clone() };
    let method = view.method;
    let url = pr.url.clone();
    let mut row = h_flex().gap_2().flex_wrap();

    // Drafts merge (or auto-merge) only once marked ready, on the host.
    if pr.state == PrState::Open {
        let can_merge = detail.mergeable.can_merge() && pr.state != PrState::Draft;
        let auto = detail.auto_merge.is_some();
        let view_handle = cx.weak_entity();
        let menu_methods = methods.clone();
        let main = if can_merge {
            Button::new("forge-merge")
                .primary()
                .small()
                .icon(Lucide::GitMerge)
                .label(format!("{}…", method.label()))
                .loading(busy == Some("merge"))
                .on_click(cx.listener(move |this, _, window, cx| this.confirm_merge(method, window, cx)))
        } else if auto {
            Button::new("forge-merge")
                .small()
                .icon(Lucide::GitMerge)
                .label("Disable auto-merge")
                .loading(busy == Some("auto-off"))
                .on_click(cx.listener(|this, _, window, cx| this.set_auto_merge(false, window, cx)))
        } else {
            Button::new("forge-merge")
                .small()
                .icon(Lucide::GitMerge)
                .label("Enable auto-merge")
                .loading(busy == Some("auto"))
                .tooltip(format!("Merge with “{}” once checks and reviews pass.", method.label()))
                .on_click(cx.listener(|this, _, window, cx| this.set_auto_merge(true, window, cx)))
        };
        row = row.child(
            DropdownButton::new("forge-merge-menu")
                .button(main)
                .disabled(busy.is_some())
                .menu_accessibility_label("Merge options")
                .dropdown_menu(move |mut menu, _, _| {
                    for m in &menu_methods {
                        let (m, view) = (*m, view_handle.clone());
                        menu = menu.item(PopupMenuItem::new(m.label()).checked(m == method).on_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.method = m;
                                cx.notify();
                            });
                        }));
                    }
                    let view = view_handle.clone();
                    menu.separator().item(
                        PopupMenuItem::new(if auto { "Disable auto-merge" } else { "Enable auto-merge" }).on_click(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| this.set_auto_merge(!auto, window, cx));
                        }),
                    )
                }),
        );
    }
    if failing > 0 {
        row = row.child(
            Button::new("forge-fix-checks")
                .small()
                .icon(Lucide::Wrench)
                .label(if failing == 1 { "Fix the failing check".to_owned() } else { format!("Fix {failing} failing checks") })
                .tooltip("Send the failing checks’ logs to the agent on this branch")
                .loading(busy == Some("fix"))
                .disabled(busy.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.fix_checks(window, cx))),
        );
    }
    if pr.state.is_open() && detail.mergeable == Mergeability::Behind {
        row = row.child(
            Button::new("forge-update-branch")
                .small()
                .outline()
                .icon(IconName::RefreshCw)
                .label("Update branch")
                .tooltip(format!("Bring {}’s new commits into {}", pr.base, pr.head))
                .loading(busy == Some("update-branch"))
                .disabled(busy.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.update_pr(PrAction::UpdateBranch, window, cx))),
        );
    }
    if pr.state.is_open() {
        let view_handle = cx.weak_entity();
        row = row.child(
            DropdownButton::new("forge-checkout-menu")
                .button(
                    Button::new("forge-checkout")
                        .small()
                        .outline()
                        .icon(Lucide::GitBranch)
                        .label("Open in a thread")
                        .tooltip("Check out the branch on its own worktree, or go to the thread that has it")
                        .loading(matches!(busy, Some("checkout" | "checkout-here")))
                        .on_click(cx.listener(|this, _, window, cx| this.checkout(window, cx))),
                )
                .small()
                .outline()
                .disabled(busy.is_some())
                .menu_accessibility_label("Check out options")
                .dropdown_menu(move |menu, _, _| {
                    let (worktree, here) = (view_handle.clone(), view_handle.clone());
                    menu.min_w(px(260.))
                        .item(PopupMenuItem::new("On its own worktree").icon(Lucide::GitFork).on_click(move |_, window, cx| {
                            let _ = worktree.update(cx, |this, cx| this.checkout(window, cx));
                        }))
                        .item(PopupMenuItem::new("In the project folder").icon(IconName::Folder).on_click(move |_, window, cx| {
                            let _ = here.update(cx, |this, cx| this.checkout_here(window, cx));
                        }))
                }),
        );
    }
    row.child(div().flex_1()).child(
        h_flex().gap_1().child(render_more(view, detail, cx)).child(
            Button::new("forge-open-pr")
                .ghost()
                .small()
                .icon(IconName::ExternalLink)
                .tooltip(format!("Open on {}", view.forge_kind().label()))
                .on_click(move |_, _, cx| ForgeView::open_url(&url, cx)),
        ),
    )
}

/// The state changes that fit the pull request now, in an overflow menu.
pub fn state_actions(detail: &PullRequestDetail) -> Vec<PrAction> {
    match detail.pr.state {
        PrState::Draft => vec![PrAction::MarkReady, PrAction::UpdateBranch, PrAction::RebaseBranch, PrAction::Close],
        PrState::Open => vec![PrAction::MarkDraft, PrAction::UpdateBranch, PrAction::RebaseBranch, PrAction::Close],
        PrState::Closed => vec![PrAction::Reopen, PrAction::DeleteBranch],
        PrState::Merged => vec![PrAction::DeleteBranch],
    }
}

/// What a menu item does to the page.
type MenuRun = std::rc::Rc<dyn Fn(&mut ForgeView, &mut Window, &mut Context<ForgeView>)>;

fn render_more(view: &ForgeView, detail: &PullRequestDetail, cx: &mut Context<ForgeView>) -> impl IntoElement {
    let actions = state_actions(detail);
    let behind = detail.mergeable == Mergeability::Behind;
    let merged = detail.pr.state == PrState::Merged;
    let (handle, busy) = (cx.weak_entity(), view.busy.is_some());
    let revert = handle.clone();
    let listed: Vec<PullRequest> = view.prs.value.as_ref().map(|l| l.items.clone()).unwrap_or_default();
    let stacked = detail.pr.state.is_open() && orbit_core::forge::stack::parent(&listed, &detail.pr).is_some();
    let waiting = detail.waiting_runs.len();
    let fork = detail.pr.cross_repo && detail.pr.state.is_open();
    let maintainer = detail.maintainer_can_modify;
    let (project, number, method) = (view.project, detail.pr.number, view.method);
    let extra = handle.clone();
    Button::new("forge-pr-more").ghost().small().icon(IconName::Ellipsis).tooltip("More actions").disabled(busy).dropdown_menu(move |mut menu, _, _| {
        menu = menu.min_w(px(220.));
        for action in &actions {
            let (action, handle) = (*action, handle.clone());
            if matches!(action, PrAction::Close | PrAction::DeleteBranch) && !menu.is_empty() {
                menu = menu.separator();
            }
            let item = PopupMenuItem::new(action.label())
                .icon(match action {
                    PrAction::MarkReady => Icon::new(IconName::Eye),
                    PrAction::MarkDraft => Icon::new(IconName::EyeOff),
                    PrAction::UpdateBranch => Icon::new(IconName::RefreshCw),
                    PrAction::RebaseBranch => Icon::new(Lucide::GitBranch),
                    PrAction::Close => Icon::new(IconName::CircleX),
                    PrAction::Reopen => Icon::new(Lucide::RotateCcw),
                    PrAction::DeleteBranch => Icon::new(Lucide::Trash),
                })
                // Updating helps only when the base moved on.
                .disabled(matches!(action, PrAction::UpdateBranch | PrAction::RebaseBranch) && !behind)
                .on_click(move |_, window, cx| {
                    let _ = handle.update(cx, |this, cx| this.update_pr(action, window, cx));
                });
            menu = menu.item(item);
        }
        if let Some(project) = project {
            let item = |label: &str, icon: Icon, run: MenuRun| {
                let extra = extra.clone();
                PopupMenuItem::new(label.to_owned()).icon(icon).on_click(move |_, window, cx| {
                    let run = run.clone();
                    let _ = extra.update(cx, |this, cx| run(this, window, cx));
                })
            };
            menu = menu.separator();
            if stacked {
                menu = menu
                    .item(item("Merge stack", Icon::new(Lucide::GitMerge), std::rc::Rc::new(move |this, window, cx| {
                        this.write("merge-stack", ForgeCommand::MergeStack { project, number, method }, window, cx)
                    })))
                    .item(item("Rebase stack", Icon::new(Lucide::GitBranch), std::rc::Rc::new(move |this, window, cx| {
                        this.write("rebase-stack", ForgeCommand::RebaseStack { project, number }, window, cx)
                    })));
            }
            if waiting > 0 {
                let label = if waiting == 1 { "Approve 1 workflow run".to_owned() } else { format!("Approve {waiting} workflow runs") };
                menu = menu.item(item(&label, Icon::new(Lucide::CircleCheckBig), std::rc::Rc::new(move |this, window, cx| {
                    this.write("approve-runs", ForgeCommand::ApproveWorkflows { project, number }, window, cx)
                })));
            }
            if fork {
                let edits = extra.clone();
                menu = menu.item(PopupMenuItem::new("Allow edits by maintainers").checked(maintainer).on_click(move |_, window, cx| {
                    let edit = PrEdit::MaintainerEdits { allow: !maintainer };
                    let _ = edits.update(cx, |this, cx| this.write("maintainer-edits", ForgeCommand::EditPullRequest { project, number, edit }, window, cx));
                }));
            }
            menu = menu.item(item("Write a review guide", Icon::new(Lucide::Signpost), std::rc::Rc::new(move |this, window, cx| {
                let config = this.config(cx);
                this.run_to_thread("guide", ForgeCommand::StartReviewGuide { project, number, config }, window, cx)
            })));
        }
        if merged {
            let revert = revert.clone();
            menu = menu.separator().item(PopupMenuItem::new("Revert…").icon(Icon::new(Lucide::Undo2)).on_click(move |_, window, cx| {
                let _ = revert.update(cx, |this, cx| this.confirm_revert(window, cx));
            }));
        }
        menu
    })
}

/// One line on whether it can merge now, and why not.
fn merge_status(detail: &PullRequestDetail, cx: &App) -> Div {
    let theme = cx.theme();
    let pr = &detail.pr;
    let (icon, color, text) = match pr.state {
        PrState::Merged => (Icon::new(Lucide::GitMerge), theme.magenta, "Merged".to_owned()),
        PrState::Closed => (Icon::new(IconName::CircleX), theme.muted_foreground, "Closed without merging".to_owned()),
        _ => {
            let review = match pr.review {
                ReviewDecision::Approved => " · approved",
                ReviewDecision::ChangesRequested => " · changes requested",
                ReviewDecision::ReviewRequired => " · review required",
                ReviewDecision::None => "",
            };
            let auto = detail.auto_merge.map(|m| format!(" · auto-merge on ({})", m.label().to_lowercase())).unwrap_or_default();
            let (icon, color) = match detail.mergeable {
                Mergeability::Clean => (Icon::new(IconName::CircleCheck), theme.success),
                Mergeability::Unstable | Mergeability::Blocked | Mergeability::Behind => (Icon::new(IconName::CircleAlert), theme.warning),
                Mergeability::Conflicting => (Icon::new(IconName::CircleX), theme.danger),
                Mergeability::Unknown | Mergeability::Draft => (Icon::new(IconName::Info), theme.muted_foreground),
            };
            (icon, color, format!("{}{review}{auto}", detail.mergeable.label()))
        }
    };
    // The file count is on the Code tab under it; the line keeps the size
    // of the change, which the tab doesn't say.
    h_flex()
        .gap_2()
        .text_sm()
        .child(icon.small().text_color(color))
        .child(text)
        .when(pr.additions + pr.deletions > 0, |el| {
            el.child(div().text_color(theme.muted_foreground).child("·"))
                .child(h_flex().gap_1().child(div().text_color(theme.success).child(format!("+{}", pr.additions))).child(
                    div().text_color(theme.danger).child(format!("−{}", pr.deletions)),
                ))
        })
}

/// A section's header on a pull request's or an issue's page: its title on
/// a hairline rule, with an optional count or summary after it. Every
/// section of those pages (Checks, Workflow runs, Description, Activity,
/// Linked pull requests, History, Comments) uses this one.
pub(crate) fn section(title: impl Into<SharedString>, trailing: Option<String>, cx: &App) -> Div {
    let theme = cx.theme();
    // One height for every section's header, with or without a button in
    // it (Checks has Rerun), so the titles sit at the same distance from
    // their rule.
    h_flex()
        .h_8()
        .gap_2()
        .border_b_1()
        .border_color(theme.border)
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(title.into()))
        .when_some(trailing, |el, t| el.child(div().text_xs().text_color(theme.muted_foreground).child(t)))
}

fn render_checks(view: &ForgeView, detail: &PullRequestDetail, cx: &mut Context<ForgeView>) -> Div {
    let theme = cx.theme().clone();
    let s = detail.pr.checks;
    let mut parts = Vec::new();
    if s.failed > 0 {
        parts.push(format!("{} failing", s.failed));
    }
    if s.pending > 0 {
        parts.push(format!("{} running", s.pending));
    }
    if s.passed > 0 {
        parts.push(format!("{} passed", s.passed));
    }
    if s.other > 0 {
        parts.push(format!("{} skipped", s.other));
    }
    let now = now_ms();
    let (shown, folded) = shown_checks(&detail.checks, view.all_checks, &|c| view.logs.contains_key(&check_key(c)));
    let quiet = quiet_counts(&detail.checks);
    let rows = shown.into_iter().map(|i| (i, &detail.checks[i])).map(|(i, c)| {
        let duration = match (c.started_ms, c.finished_ms) {
            (0, _) => String::new(),
            (start, 0) if c.state.is_pending() => format::duration(now.saturating_sub(start)),
            (start, end) if end >= start => format::duration(end - start),
            _ => String::new(),
        };
        let url = c.url.clone();
        // A job Orbit can read opens its log in place; others open on the host.
        let readable = !c.job.is_empty();
        let log = view.logs.get(&check_key(c));
        let open = log.is_some();
        let check = c.clone();
        let row = h_flex()
            .id(("forge-check", i))
            .h_8()
            .px_2()
            .gap_2()
            .rounded(theme.radius)
            .cursor_default()
            .when(open, |el| el.bg(theme.muted))
            .when(readable, |el| {
                el.hover(|s| s.bg(theme.list_hover)).on_click(cx.listener(move |this, _, _, cx| this.toggle_log(&check, cx)))
            })
            .when(!readable && !url.is_empty(), |el| {
                // Opens a page on the host: a link's pointer, as a linked
                // pull request's row has.
                let url = url.clone();
                el.cursor_pointer().hover(|s| s.bg(theme.list_hover)).on_click(move |_, _, cx| ForgeView::open_url(&url, cx))
            })
            .child(
                h_flex().w_3().flex_none().justify_center().when(readable, |el| {
                    el.child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(theme.muted_foreground))
                }),
            )
            .child(glyph::check(("forge-check-glyph", i), c.state, cx))
            .child(div().flex_1().min_w_0().truncate().text_sm().child(c.name.clone()))
            // A fixed lane, so the workflow names form one column.
            .child(div().w(rems(10.)).flex_none().truncate().text_xs().text_color(theme.muted_foreground).child(c.group.clone()))
            .child(div().w(rems(4.5)).flex_none().text_right().text_xs().text_color(theme.muted_foreground).child(duration))
            .child(h_flex().w_6().flex_none().justify_center().when(!url.is_empty(), |el| {
                el.child(
                    Button::new(("forge-check-open", i))
                        .ghost()
                        .xsmall()
                        .icon(IconName::ExternalLink)
                        .named_tooltip("Open on the host")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            ForgeView::open_url(&url, cx)
                        }),
                )
            }));
        let body = log.map(|slot| {
            let content: AnyElement = match (&slot.value, &slot.error) {
                (Some(text), _) if text.trim().is_empty() => {
                    div().text_xs().text_color(theme.muted_foreground).child("The log is empty.").into_any_element()
                }
                (Some(text), _) => div()
                    .id(("forge-check-log-text", i))
                    .max_h(rems(22.))
                    .overflow_y_scroll()
                    .child(
                        TextView::markdown(
                            SharedString::from(format!("forge-check-log-{i}")),
                            format!("```text\n{}\n```", text.trim_end().replace("```", "ˋˋˋ")),
                        )
                        .selectable(true),
                    )
                    .into_any_element(),
                (None, Some(error)) => div().text_xs().text_color(theme.danger).whitespace_normal().child(error.clone()).into_any_element(),
                (None, None) => h_flex().gap_2().text_xs().text_color(theme.muted_foreground).child(Spinner::new().xsmall()).child("Reading the log…").into_any_element(),
            };
            div().pl_7().pr_2().pb_2().child(content)
        });
        v_flex().child(row).children(body)
    });
    let failing = s.failed > 0;
    let rerun = (!detail.checks.is_empty() && detail.pr.state.is_open()).then(|| {
        let busy = view.busy;
        let handle = cx.weak_entity();
        DropdownButton::new("forge-rerun-menu")
            .button(
                Button::new("forge-rerun")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RotateCw)
                    .label(if failing { "Rerun failed" } else { "Rerun" })
                    .loading(matches!(busy, Some("rerun" | "rerun-all")))
                    .on_click(cx.listener(move |this, _, window, cx| this.rerun_checks(failing, window, cx))),
            )
            .ghost()
            .xsmall()
            .disabled(busy.is_some())
            .menu_accessibility_label("Rerun options")
            .dropdown_menu(move |menu, _, _| {
                let (failed, all) = (handle.clone(), handle.clone());
                menu.item(PopupMenuItem::new("Rerun failed checks").disabled(!failing).on_click(move |_, window, cx| {
                    let _ = failed.update(cx, |this, cx| this.rerun_checks(true, window, cx));
                }))
                .item(PopupMenuItem::new("Rerun every check").on_click(move |_, window, cx| {
                    let _ = all.update(cx, |this, cx| this.rerun_checks(false, window, cx));
                }))
            })
    });
    // The passed and skipped checks fold into one row that shows them; once
    // shown, a row at the end folds them again.
    let fold = (folded > 0 || (view.all_checks && quiet.0 + quiet.1 > QUIET_ROWS)).then(|| {
        let expanded = folded == 0;
        h_flex()
            .id("forge-checks-fold")
            .h_8()
            .px_2()
            .gap_2()
            .rounded(theme.radius)
            .cursor_default()
            .text_sm()
            .text_color(theme.muted_foreground)
            .hover(|s| s.bg(theme.list_hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.all_checks = !this.all_checks;
                cx.notify();
            }))
            .child(
                h_flex()
                    .w_3()
                    .flex_none()
                    .justify_center()
                    .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall()),
            )
            .child(glyph::check("forge-checks-fold-glyph", if quiet.0 > 0 { CheckState::Passed } else { CheckState::Skipped }, cx))
            .child(div().flex_1().min_w_0().truncate().child(fold_label(quiet, expanded)))
    });
    v_flex()
        .gap_1()
        .child(section("Checks", (!parts.is_empty()).then(|| parts.join(" · ")), cx).child(div().flex_1()).children(rerun))
        .when(detail.checks.is_empty(), |el| {
            el.child(div().py_2().text_sm().text_color(theme.muted_foreground).child("No checks ran on this commit."))
        })
        .children(rows)
        .children(fold)
}

/// More passed and skipped checks than this, and they fold into one row.
const QUIET_ROWS: usize = 3;

/// Passed, and skipped or neutral: checks that need no look.
fn is_quiet(state: CheckState) -> bool {
    matches!(state, CheckState::Passed | CheckState::Skipped | CheckState::Neutral)
}

/// How many checks passed, and how many were skipped (or neutral).
fn quiet_counts(checks: &[Check]) -> (usize, usize) {
    let passed = checks.iter().filter(|c| c.state == CheckState::Passed).count();
    let skipped = checks.iter().filter(|c| matches!(c.state, CheckState::Skipped | CheckState::Neutral)).count();
    (passed, skipped)
}

/// The checks shown as rows, by index, and how many quiet ones are folded
/// away. Failing, running, queued and cancelled ones always show; quiet
/// ones fold once there are more than [`QUIET_ROWS`], unless `all` is set
/// or one of them has its log open (`open`).
pub fn shown_checks(checks: &[Check], all: bool, open: &dyn Fn(&Check) -> bool) -> (Vec<usize>, usize) {
    let quiet = checks.iter().filter(|c| is_quiet(c.state)).count();
    let fold = !all && quiet > QUIET_ROWS && !checks.iter().any(|c| is_quiet(c.state) && open(c));
    if !fold {
        return ((0..checks.len()).collect(), 0);
    }
    ((0..checks.len()).filter(|i| !is_quiet(checks[*i].state)).collect(), quiet)
}

/// The fold row's words: what it shows, or that it hides them again.
fn fold_label((passed, skipped): (usize, usize), expanded: bool) -> String {
    let what = match (passed, skipped) {
        (0, s) => format!("{s} skipped"),
        (p, 0) => format!("{p} passed"),
        (p, s) => format!("{p} passed and {s} skipped"),
    };
    if expanded { format!("Hide {what} checks") } else { format!("Show {what} checks") }
}

/// Which conversation entry an anchor lands on: the comment it names, else
/// the start of the activity (a review, an event: entries Orbit can't
/// name).
pub fn landing_entry(comments: &[Comment], anchor: &str) -> Option<usize> {
    (!anchor.is_empty()).then(|| comments.iter().position(|c| c.anchor.eq_ignore_ascii_case(anchor))).flatten()
}

/// Whether a review is an entry of its own in the timeline: one with words
/// or a verdict. A bare "commented" review only carries comments on the
/// code, which show with the code.
fn review_is_entry(review: &Review) -> bool {
    !review.body.trim().is_empty() || review.state != ReviewState::Commented
}

fn render_conversation(view: &ForgeView, detail: &PullRequestDetail, reveal: Option<ScrollAnchor>, cx: &mut Context<ForgeView>) -> Div {
    let theme = cx.theme().clone();
    let number = detail.pr.number;
    // Reviews and comments in one timeline, oldest first.
    enum Entry<'a> {
        Review(&'a Review),
        Comment(&'a Comment),
    }
    let mut entries: Vec<(u64, Entry)> = detail
        .reviews
        .iter()
        .filter(|r| review_is_entry(r))
        .map(|r| (r.submitted_ms, Entry::Review(r)))
        .chain(detail.comments.iter().map(|c| (c.created_ms, Entry::Comment(c))))
        .collect();
    entries.sort_by_key(|(at, _)| *at);
    let marked = view.revealed.as_deref().and_then(|a| landing_entry(&detail.comments, a)).map(|ix| &detail.comments[ix]);
    let mut reveal = reveal;
    // Not a comment Orbit can name: the activity's start instead.
    let activity_anchor = if marked.is_none() { reveal.take() } else { None };
    let now = now_ms();
    let body = if detail.body.trim().is_empty() {
        div().text_sm().text_color(theme.muted_foreground).child("No description.").into_any_element()
    } else {
        super::media::render(&format!("forge-pr-body-{number}"), &detail.body, view.media_resolver(cx), cx)
    };
    let items = entries.into_iter().enumerate().map(|(i, (at, entry))| {
        let controls = match &entry {
            Entry::Comment(c) => super::talk::comment_controls(view, super::edit::Subject::Pr, c, cx),
            Entry::Review(_) => None,
        };
        let is_marked = matches!(&entry, Entry::Comment(c) if marked.is_some_and(|m| std::ptr::eq(*c, m)));
        let (author, verdict, body, location) = match entry {
            Entry::Review(r) => {
                let verdict = match r.state {
                    ReviewState::Approved => Some(("approved", theme.success)),
                    ReviewState::ChangesRequested => Some(("requested changes", theme.warning)),
                    ReviewState::Dismissed => Some(("review dismissed", theme.muted_foreground)),
                    _ => Some(("reviewed", theme.muted_foreground)),
                };
                (r.author.clone(), verdict, r.body.clone(), None)
            }
            Entry::Comment(c) => {
                let location = c.path.as_ref().map(|p| match c.line {
                    Some(line) => format!("{p}:{line}"),
                    None => p.clone(),
                });
                (c.author.clone(), None, c.body.clone(), location)
            }
        };
        v_flex()
            .id(("forge-pr-entry", i))
            .when(is_marked, |el| el.anchor_scroll(reveal.take()))
            .gap_1p5()
            // The entry an address named: a soft fill on its own surface
            // (no edge bar); the negative margin keeps its text on the
            // section's spine.
            .when(is_marked, |el| el.mx_neg_3().px_3().py_2().rounded(theme.radius).bg(theme.list_active))
            .child(
                h_flex()
                    .gap_1p5()
                    .text_sm()
                    .child(div().font_weight(FontWeight::MEDIUM).child(author))
                    .when_some(verdict, |el, (text, color)| el.child(div().text_color(color).child(text)))
                    .when_some(location, |el, loc| {
                        el.child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(loc))
                    })
                    .child(div().text_xs().text_color(theme.muted_foreground).child(format::relative_time(at, now))),
            )
            .when(!body.trim().is_empty(), |el| {
                el.child(TextView::markdown(SharedString::from(format!("forge-pr-{number}-note-{i}")), body).selectable(true))
            })
            .children(controls)
    });
    let items: Vec<Stateful<Div>> = items.collect();
    // The count is what the timeline shows: a review with no words of its
    // own (its comments are on the code) isn't an entry, so it isn't counted.
    let shown = items.len();
    v_flex()
        .gap_4()
        .child(v_flex().gap_2().child(section("Description", None, cx)).child(body).when(!detail.reactions.is_empty(), |el| {
            el.child(h_flex().gap_1().children(detail.reactions.iter().map(|r| {
                div().px_1p5().rounded_full().border_1().border_color(if r.mine { theme.primary } else { theme.border }).text_xs().child(format!("{} {}", r.reaction.emoji(), r.count))
            })))
        }))
        .child(
            v_flex()
                .gap_4()
                .child(section("Activity", Some(shown.to_string()), cx).id("forge-pr-activity").anchor_scroll(activity_anchor))
                .when(shown == 0, |el| {
                    el.child(div().text_sm().text_color(theme.muted_foreground).child("No reviews or comments yet."))
                })
                .children(items),
        )
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::state_actions;

    fn check(name: &str, state: CheckState) -> Check {
        Check { name: name.into(), state, ..Default::default() }
    }

    #[test]
    fn passed_and_skipped_checks_fold_once_there_are_many() {
        use CheckState::*;
        let few = [check("a", Failed), check("b", Passed), check("c", Skipped)];
        assert_eq!(super::shown_checks(&few, false, &|_| false), (vec![0, 1, 2], 0), "a short list shows whole");

        let many = [check("lint", Passed), check("test", Failed), check("a", Passed), check("b", Skipped), check("run", Running), check("c", Neutral)];
        assert_eq!(super::shown_checks(&many, false, &|_| false), (vec![1, 4], 4), "what needs a look stays, in order");
        assert_eq!(super::shown_checks(&many, true, &|_| false).1, 0, "shown on request");
        // A quiet check whose log is open keeps the rows out.
        assert_eq!(super::shown_checks(&many, false, &|c| c.name == "lint").1, 0);

        assert_eq!(super::quiet_counts(&many), (2, 2));
        assert_eq!(super::fold_label((26, 15), false), "Show 26 passed and 15 skipped checks");
        assert_eq!(super::fold_label((5, 0), true), "Hide 5 passed checks");
        assert_eq!(super::fold_label((0, 4), false), "Show 4 skipped checks");
    }

    #[test]
    fn an_anchor_lands_on_the_comment_it_names() {
        let comment = |anchor: &str| Comment { anchor: anchor.into(), ..Default::default() };
        let comments = [comment("issuecomment-1"), comment(""), comment("issuecomment-7")];
        assert_eq!(super::landing_entry(&comments, "issuecomment-7"), Some(2));
        assert_eq!(super::landing_entry(&comments, "IssueComment-1"), Some(0));
        // A review or an event: no comment of its own, so the activity's start.
        assert_eq!(super::landing_entry(&comments, "pullrequestreview-3"), None);
        assert_eq!(super::landing_entry(&comments, ""), None, "an empty anchor names nothing");
    }

    #[test]
    fn a_bare_commented_review_is_not_a_timeline_entry() {
        let review = |state: ReviewState, body: &str| Review { state, body: body.into(), ..Default::default() };
        // Its comments are on the code; the Activity count leaves it out too.
        assert!(!super::review_is_entry(&review(ReviewState::Commented, "  ")));
        assert!(super::review_is_entry(&review(ReviewState::Commented, "Looks close.")));
        assert!(super::review_is_entry(&review(ReviewState::Approved, "")));
        assert!(super::review_is_entry(&review(ReviewState::ChangesRequested, "")));
    }

    #[test]
    fn the_overflow_offers_what_fits_the_state() {
        let mut d = PullRequestDetail::default();
        d.pr.state = PrState::Draft;
        assert_eq!(state_actions(&d), [PrAction::MarkReady, PrAction::UpdateBranch, PrAction::RebaseBranch, PrAction::Close]);
        d.pr.state = PrState::Open;
        assert_eq!(state_actions(&d)[0], PrAction::MarkDraft);
        d.pr.state = PrState::Closed;
        assert_eq!(state_actions(&d), [PrAction::Reopen, PrAction::DeleteBranch]);
        d.pr.state = PrState::Merged;
        assert_eq!(state_actions(&d), [PrAction::DeleteBranch]);
    }
}
