//! The thread details card, a surface of the right panel: what the thread
//! works in and on, who it is related to, and how much it has used, one
//! row per item. Settings › Chat › Thread details picks the items and their
//! order; a row's right-click menu moves or hides it too.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use super::linked::Relation;
use super::view_prefs::DetailItem;
use crate::assets::Lucide;
use crate::{format, t};

/// How often machine load is read while the card shows it.
const LOAD_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// A context fill as a percentage, `None` without a known window.
pub fn context_percent(usage: &Usage) -> Option<u64> {
    (usage.context_window > 0).then(|| (usage.context_tokens * 100 / usage.context_window).min(100))
}

/// "3 of 5 done" for the latest plan, if any.
pub fn plan_progress(items: &[Item]) -> Option<(usize, usize)> {
    items.iter().rev().find_map(|i| match &i.body {
        ItemBody::Plan { steps } if !steps.is_empty() => Some((steps.iter().filter(|s| s.state == StepState::Done).count(), steps.len())),
        _ => None,
    })
}

/// The agents this thread had before its current one (handoffs), oldest
/// first.
pub fn previous_agents(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::Handoff(h) => Some(h.from.clone()),
            _ => None,
        })
        .collect()
}

/// What the agent handed the user, newest first: each file it sent and
/// each page it drew, labelled by the delivery's title when there is one.
pub fn outputs(items: &[Item]) -> Vec<(String, Attachment)> {
    let mut out = Vec::new();
    for i in items.iter().rev() {
        if let ItemBody::Delivery(d) = &i.body {
            for a in &d.attachments {
                let label = match d.kind {
                    DeliveryKind::Html if !d.title.is_empty() => d.title.clone(),
                    _ => a.name.clone(),
                };
                out.push((label, a.clone()));
            }
        }
    }
    out
}

impl ThreadView {
    /// Reads the host's load every few seconds while the card shows it.
    fn poll_load(&mut self, cx: &mut Context<Self>) {
        if self.load_polling {
            return;
        }
        self.load_polling = true;
        self._load_poll = cx.spawn(async move |this, cx| {
            loop {
                let Ok(task) = this.update(cx, |this, cx| {
                    let wanted = this.right.showing(&super::right_panel::Surface::Details)
                        && crate::prefs::get(cx).thread_details.shown().contains(&DetailItem::MachineLoad);
                    wanted.then(|| this.app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Resources), cx)))
                }) else {
                    return;
                };
                let Some(task) = task else {
                    let _ = this.update(cx, |this, _| this.load_polling = false);
                    return;
                };
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    if let Ok(Reply::Host(HostReply::Resources(load))) = result {
                        this.machine_load = Some(load);
                        cx.notify();
                    }
                });
                cx.background_executor().timer(LOAD_EVERY).await;
            }
        });
    }
}

/// One item: a heading that folds it (a click, or Enter and Space once
/// focused), an optional command on the heading's far side, and its body.
/// The chevron shows on hover and while folded; items are set apart by
/// space, not rules.
#[allow(clippy::too_many_arguments)]
fn row(
    item: DetailItem,
    view: WeakEntity<ThreadView>,
    folded: bool,
    count: Option<AnyElement>,
    action: Option<AnyElement>,
    theme: &gpui_kit::component::Theme,
    body: AnyElement,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let menu_view = view.clone();
    let fold = move |_: &mut Window, cx: &mut App| {
        let _ = view.update(cx, |this, cx| {
            if !this.details_folded.remove(&item) {
                this.details_folded.insert(item);
            }
            cx.notify();
        });
    };
    let head_focus = crate::ui::row_focus(SharedString::from(format!("detail-head-focus-{item:?}")), window, cx);
    let group: SharedString = format!("detail-head-{item:?}").into();
    let click = fold.clone();
    v_flex()
        .id(SharedString::from(format!("detail-{item:?}")))
        .gap_0p5()
        .context_menu(move |menu, _, _| {
            let edit = |f: fn(&mut super::view_prefs::DetailsPrefs, DetailItem)| {
                let view = menu_view.clone();
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    crate::prefs::update(cx, |p| f(&mut p.thread_details, item));
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            };
            menu.item(PopupMenuItem::new("Move up").icon(Lucide::ArrowUp).on_click(edit(|d, i| d.step(i, -1))))
                .item(PopupMenuItem::new("Move down").icon(Lucide::ArrowDown).on_click(edit(|d, i| d.step(i, 1))))
                .item(PopupMenuItem::new(format!("Hide {}", item.label())).on_click(edit(|d, i| d.set_shown(i, false))))
        })
        .child(
            h_flex()
                .h_6()
                .gap_2()
                .child(
                    crate::ui::focusable_row(h_flex().id(group.clone()), &head_focus, fold, theme)
                        .group(group.clone())
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .gap_1()
                        // The label stays on the panel's edge; the ring and
                        // hover reach past it.
                        .px_1()
                        .mx_neg_1()
                        .rounded(theme.radius)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .hover(|s| s.text_color(theme.foreground))
                        .on_click(move |_, window, cx| click(window, cx))
                        .child(div().min_w_0().truncate().child(item.label()))
                        .when_some(count, |el, n| el.child(h_flex().gap_1p5().font_weight(FontWeight::NORMAL).child(n)))
                        .child(
                            div()
                                .when(!folded, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
                                .child(Icon::new(if folded { IconName::ChevronRight } else { IconName::ChevronDown }).xsmall()),
                        ),
                )
                .children(action),
        )
        .when(!folded, |el| el.child(body))
        .into_any_element()
}

/// A line of an item: a muted icon and its text, which truncates. Every
/// line has the same height, so the items keep one rhythm; callers add a
/// note on the far side.
fn prop(icon: impl Into<Icon>, text: impl Into<SharedString>, theme: &gpui_kit::component::Theme) -> Div {
    h_flex()
        .h_7()
        .gap_2()
        .min_w_0()
        .text_sm()
        .child(icon.into().small().flex_none().text_color(theme.muted_foreground))
        .child(div().flex_1().min_w_0().truncate().child(text.into()))
}

/// The quiet note on a line's far side: a size, a count, a kind.
pub(super) fn note(text: impl Into<SharedString>, theme: &gpui_kit::component::Theme) -> Div {
    div().flex_none().text_xs().text_color(theme.muted_foreground).child(text.into())
}

/// A [`prop`] that does something: hover shows it, Tab reaches it, Enter
/// and Space press it.
#[allow(clippy::too_many_arguments)]
pub(super) fn link(
    id: impl Into<SharedString>,
    icon: impl Into<Icon>,
    text: impl Into<SharedString>,
    theme: &gpui_kit::component::Theme,
    window: &mut Window,
    cx: &App,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let focus = crate::ui::row_focus(SharedString::from(format!("{id}-focus")), window, cx);
    let click = activate.clone();
    crate::ui::focusable_row(prop(icon, text, theme).id(id), &focus, activate, theme)
        .px_2()
        .mx_neg_2()
        .rounded(theme.radius)
        .cursor_default()
        .hover(|s| s.bg(theme.muted))
        .on_click(move |_, window, cx| click(window, cx))
}

/// A body line that says there is nothing to show.
fn empty(text: impl Into<SharedString>, theme: &gpui_kit::component::Theme) -> Div {
    h_flex().h_7().text_sm().text_color(theme.muted_foreground).child(text.into())
}

/// A thin bar `fraction` full, with its caption and figure under it.
fn bar(fraction: f32, color: Hsla, caption: String, figure: String, theme: &gpui_kit::component::Theme) -> Div {
    v_flex()
        .pt_1p5()
        .gap_1p5()
        .child(
            div()
                .h_1()
                .w_full()
                .rounded_full()
                .bg(theme.muted)
                .child(div().h_full().rounded_full().w(relative(fraction.clamp(0.0, 1.0))).bg(color)),
        )
        .child(
            h_flex()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(div().flex_1().min_w_0().truncate().child(caption))
                .child(figure),
        )
}

/// Figures side by side, each over its label.
fn stats(cells: Vec<(&'static str, String)>, theme: &gpui_kit::component::Theme) -> Div {
    h_flex().pt_0p5().gap_5().children(cells.into_iter().map(|(label, value)| {
        v_flex()
            .min_w_0()
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(value))
            .child(div().text_xs().text_color(theme.muted_foreground).child(label))
    }))
}

/// "↑2 ↓1", leaving out a direction with nothing in it; `None` when in step.
fn sync_note(ahead: u32, behind: u32) -> Option<String> {
    let parts: Vec<String> =
        [(ahead, '↑'), (behind, '↓')].into_iter().filter(|(n, _)| *n > 0).map(|(n, arrow)| format!("{arrow}{n}")).collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
}

/// How many changed files the card lists before "N more…".
const CHANGES_SHOWN: usize = 5;

/// The card.
pub(crate) fn render(this: &mut ThreadView, window: &mut Window, cx: &mut Context<ThreadView>) -> AnyElement {
    let theme = cx.theme().clone();
    let shown = crate::prefs::get(cx).thread_details.shown();
    if shown.contains(&DetailItem::MachineLoad) {
        this.poll_load(cx);
    }
    let view = cx.weak_entity();
    let state = this.app.read(cx).state();
    let Some(thread) = state.threads.get(&this.id).cloned() else { return div().into_any_element() };
    let items: Vec<Item> = state.timeline(this.id).map(|t| t.items().to_vec()).unwrap_or_default();
    let git = state.git.get(&WorkspaceRoot::Thread(this.id)).cloned();
    let changes: Vec<FileChange> = state.workspace.get(&this.id).cloned().unwrap_or_default();
    let usage = state.live_usage.get(&this.id).copied().unwrap_or(thread.usage);
    let targets: Vec<String> = thread
        .project
        .and_then(|p| state.project_configs.get(&p))
        .map(|c| c.targets.iter().map(|t| t.name.clone()).collect())
        .unwrap_or_default();
    let automations: Vec<String> =
        state.automations.iter().filter(|a| a.spec.target == RunTarget::Thread(this.id)).map(|a| a.spec.name.clone()).collect();
    let project = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).cloned();
    let folder = crate::files::editor::thread_folder(&thread, &state.projects).map(|p| format::tilde(&p.to_string_lossy()));
    let (host, local) = {
        let entry = this.app.read(cx).active_entry();
        let local = entry.is_local();
        (if local && entry.name.trim().is_empty() { "This computer".to_owned() } else { entry.label().to_string() }, local)
    };
    // A folder that isn't a git repository has no branch to show and
    // nothing to commit, push or open a pull request from.
    let no_git = git.as_ref().is_some_and(|g| !g.repo);
    let (files, additions, deletions) = match &git {
        Some(g) if g.changed > 0 => (g.changed as usize, g.additions, g.deletions),
        _ => (changes.len(), changes.iter().map(|f| f.additions).sum(), changes.iter().map(|f| f.deletions).sum()),
    };
    let related = super::linked::related(this, cx);
    let subagents: Vec<(ItemId, String, bool)> = items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::Tool(c) if c.kind == ToolKind::Task => {
                Some((i.id, if c.title.is_empty() { "Subagent".into() } else { c.title.clone() }, i.status == ItemStatus::Streaming))
            }
            _ => None,
        })
        .collect();
    let connectors = state.agent_prefs.prefs.servers_for(thread.project);
    let delivered = outputs(&items);
    let background = super::background::jobs(&items, &this.ended_turns);
    let now = now_ms();
    let mut rows: Vec<AnyElement> = Vec::new();
    let open_thread = |id: ThreadId| {
        let view = view.clone();
        move |window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |this, cx| this.open_linked(id, window, cx));
        }
    };
    let ship = |action: crate::forge::ShipAction| {
        let view = view.clone();
        move |window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |this, cx| this.ship_action(action, window, cx));
        }
    };
    let running = |on: bool| on.then(|| Icon::new(IconName::LoaderCircle).xsmall().text_color(theme.muted_foreground));
    for item in shown {
        let body: Option<AnyElement> = match item {
            DetailItem::Environment => {
                let (icon, name, kind) = match (&thread.workspace.worktree, &project) {
                    (Some(path), _) => (
                        Lucide::FolderGit2,
                        std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone()),
                        "Worktree",
                    ),
                    (None, Some(p)) => (Lucide::Folder, p.name.clone(), "Checkout"),
                    (None, None) => (Lucide::Folder, "Scratch folder".to_owned(), ""),
                };
                Some(
                    v_flex()
                        .child(
                            prop(icon, name, &theme)
                                .id("details-folder")
                                .when(!kind.is_empty(), |el| el.child(note(kind, &theme)))
                                .when_some(folder.clone(), |el, path| el.tooltip(tooltip(path))),
                        )
                        .child(prop(if local { Lucide::Laptop } else { Lucide::Server }, host.clone(), &theme))
                        .into_any_element(),
                )
            }
            DetailItem::OpenIn => Some(
                link("details-open-in", Lucide::SquareCode, crate::files::editor::open_label(cx), &theme, window, cx, |window, cx| {
                    window.dispatch_action(Box::new(crate::actions::OpenInEditor), cx)
                })
                .into_any_element(),
            ),
            DetailItem::Scripts if !targets.is_empty() => Some(
                v_flex()
                    .children(targets.iter().map(|name| {
                        let (project, name) = (thread.project.map(|p| p.0).unwrap_or_default(), name.clone());
                        let run = name.clone();
                        link(format!("details-run-{name}"), Lucide::Play, name, &theme, window, cx, move |window, cx| {
                            window.dispatch_action(Box::new(crate::project::scripts::RunProjectTarget { project, name: run.clone() }), cx)
                        })
                    }))
                    .into_any_element(),
            ),
            DetailItem::Scripts => None,
            DetailItem::Branch if no_git => None,
            DetailItem::Branch => {
                let branch = git.as_ref().and_then(|g| g.branch.clone()).or_else(|| thread.workspace.branch.clone());
                branch.map(|b| {
                    let sync = git.as_ref().and_then(|g| sync_note(g.ahead, g.behind));
                    prop(Lucide::GitBranch, b.clone(), &theme)
                        .id("details-branch")
                        .tooltip(tooltip(b))
                        .when_some(sync, |el, s| el.child(note(s, &theme)))
                        .into_any_element()
                })
            }
            DetailItem::GitActions if no_git => None,
            DetailItem::GitActions => {
                let ahead = git.as_ref().map(|g| g.ahead).unwrap_or(0);
                Some(
                    v_flex()
                        .child(link("details-commit", Lucide::GitCommitHorizontal, "Commit…", &theme, window, cx, ship(crate::forge::ShipAction::Commit)))
                        .child(
                            link("details-push", Lucide::ArrowUp, "Push", &theme, window, cx, ship(crate::forge::ShipAction::Push))
                                .when(ahead > 0, |el| el.child(note(format!("{ahead} to push"), &theme))),
                        )
                        .child(link(
                            "details-pr",
                            Lucide::GitPullRequest,
                            "Pull request…",
                            &theme,
                            window,
                            cx,
                            ship(crate::forge::ShipAction::CreatePullRequest),
                        ))
                        .into_any_element(),
                )
            }
            DetailItem::Changes if files == 0 => Some(empty("No changes", &theme).into_any_element()),
            DetailItem::Changes => {
                let more = changes.len().saturating_sub(CHANGES_SHOWN);
                Some(
                    v_flex()
                        .when(changes.is_empty(), |el| el.child(
                            h_flex()
                                .id("details-changes-summary")
                                .h_7()
                                .gap_2()
                                .text_sm()
                                .child(format!("{files} file{}", if files == 1 { "" } else { "s" }))
                                .child(div().text_xs().text_color(theme.success).child(format!("+{additions}")))
                                .child(div().text_xs().text_color(theme.danger).child(format!("−{deletions}"))),
                        ))
                        .children(changes.iter().take(CHANGES_SHOWN).enumerate().map(|(n, f)| {
                            let (app, id, path) = (this.app.clone(), this.id, f.path.clone());
                            let name = std::path::Path::new(&f.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| f.path.clone());
                            let icon = match f.kind {
                                ChangeKind::Added => Lucide::FilePlus,
                                ChangeKind::Deleted => Lucide::FileMinus,
                                _ => Lucide::File,
                            };
                            link(format!("details-change-{n}"), icon, name, &theme, window, cx, move |window, cx| {
                                crate::review::open_file(app.clone(), id, None, path.clone(), window, cx)
                            })
                            .tooltip(tooltip(f.path.clone()))
                            .child(div().text_xs().text_color(theme.success).child(format!("+{}", f.additions)))
                            .child(div().text_xs().text_color(theme.danger).child(format!("−{}", f.deletions)))
                        }))
                        .when(more > 0, |el| {
                            let view = view.clone();
                            el.child(link("details-changes-more", IconName::Ellipsis, format!("{more} more"), &theme, window, cx, move |window, cx| {
                                let _ = view.update(cx, |this, cx| this.open_surface(super::right_panel::Surface::Changes, window, cx));
                            }))
                        })
                        .into_any_element(),
                )
            }
            DetailItem::Servers => {
                let servers: Vec<(String, String)> =
                    this.servers.iter().filter(|s| s.thread == Some(this.id)).map(|s| (format!("localhost:{}", s.port), s.process.clone())).collect();
                (!servers.is_empty()).then(|| {
                    v_flex().children(servers.into_iter().map(|(at, process)| prop(Lucide::Globe, at, &theme).child(note(process, &theme)))).into_any_element()
                })
            }
            DetailItem::Automations => (!automations.is_empty())
                .then(|| v_flex().children(automations.iter().map(|name| prop(Lucide::CalendarClock, name.clone(), &theme))).into_any_element()),
            DetailItem::Lineage => {
                let mut list = v_flex();
                let mut any = false;
                for r in related.iter().filter(|r| r.relation != Relation::SideChat) {
                    any = true;
                    list = list.child(
                        link(format!("lineage-{}", r.thread.0), Lucide::GitFork, r.label.clone(), &theme, window, cx, open_thread(r.thread))
                            .children(running(r.running))
                            .child(note(r.relation.label(), &theme)),
                    );
                }
                for (id, title, on) in &subagents {
                    any = true;
                    let (view, id) = (view.clone(), *id);
                    list = list.child(
                        link(format!("lineage-sub-{}", id.0), IconName::Bot, title.clone(), &theme, window, cx, move |window, cx| {
                            let _ = view.update(cx, |this, cx| this.open_subagent(id, window, cx));
                        })
                        .children(running(*on))
                        .child(note("Subagent", &theme)),
                    );
                }
                for agent in previous_agents(&items) {
                    any = true;
                    list = list.child(prop(IconName::Bot, agent, &theme).child(note("Earlier agent", &theme)));
                }
                any.then(|| list.into_any_element())
            }
            DetailItem::SideChats => {
                let chats: Vec<&super::linked::Related> = related.iter().filter(|r| r.relation == Relation::SideChat).collect();
                (!chats.is_empty()).then(|| {
                    v_flex()
                        .children(chats.iter().map(|r| {
                            link(format!("side-{}", r.thread.0), Lucide::MessagesSquare, r.label.clone(), &theme, window, cx, open_thread(r.thread))
                                .children(running(r.running))
                        }))
                        .into_any_element()
                })
            }
            DetailItem::Tasks => plan_progress(&items).map(|(done, all)| {
                bar(done as f32 / all as f32, theme.success, format!("{done} of {all} steps done"), format!("{}%", done * 100 / all), &theme)
                    .into_any_element()
            }),
            DetailItem::Usage => {
                let input = usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens;
                Some(if input + usage.output_tokens == 0 && usage.cost_micros == 0 {
                    empty("No usage yet", &theme).into_any_element()
                } else {
                    let mut cells = vec![("Input", format::tokens(input)), ("Output", format::tokens(usage.output_tokens))];
                    if usage.cost_micros > 0 {
                        cells.push(("Cost", format::cost(usage.cost_micros)));
                    }
                    stats(cells, &theme).into_any_element()
                })
            }
            DetailItem::Context => usage.context_fill().map(|fill| {
                let color = crate::usage::ring::Level::of(fill, false).color(&theme);
                bar(
                    fill,
                    color,
                    format!("{} of {} tokens", format::tokens(usage.context_tokens), format::tokens(usage.context_window)),
                    format!("{}%", context_percent(&usage).unwrap_or_default()),
                    &theme,
                )
                .into_any_element()
            }),
            DetailItem::Connectors if connectors.is_empty() => Some(empty("No MCP servers", &theme).into_any_element()),
            DetailItem::Connectors => Some(
                v_flex()
                    .children(connectors.iter().map(|s| {
                        let kind = match s.transport {
                            McpTransport::Stdio { .. } => "Local",
                            McpTransport::Http { .. } => "Remote",
                        };
                        prop(Lucide::Plug, s.name.clone(), &theme)
                            .id(SharedString::from(format!("details-mcp-{}", s.name)))
                            .tooltip(tooltip(s.transport.summary()))
                            .child(note(kind, &theme))
                    }))
                    .into_any_element(),
            ),
            DetailItem::Outputs => (!delivered.is_empty()).then(|| {
                v_flex()
                    .children(delivered.iter().enumerate().map(|(n, (label, attachment))| {
                        let view = view.clone();
                        let size = attachment.size;
                        let attachment = attachment.clone();
                        let icon = if attachment.mime == "text/html" {
                            Lucide::Globe
                        } else if attachment.mime.starts_with("image/") {
                            Lucide::Images
                        } else {
                            Lucide::File
                        };
                        link(format!("details-output-{n}"), icon, label.clone(), &theme, window, cx, move |window, cx| {
                            let _ = view.update(cx, |this, cx| this.open_attachment(attachment.clone(), window, cx));
                        })
                        .child(note(format::bytes(size), &theme))
                    }))
                    .into_any_element()
            }),
            DetailItem::BackgroundTasks => (!background.is_empty()).then(|| {
                v_flex()
                    .children(background.iter().map(|job| {
                        let (view, item, kind) = (view.clone(), job.item, job.kind);
                        let icon: Icon = match job.kind {
                            ToolKind::Task => IconName::Bot.into(),
                            ToolKind::Command => Lucide::Terminal.into(),
                            _ => Lucide::Wrench.into(),
                        };
                        link(format!("details-bg-{}", item.0), icon, job.title.clone(), &theme, window, cx, move |window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if kind == ToolKind::Task {
                                    this.open_subagent(item, window, cx);
                                } else {
                                    super::inspector::open(this.app.clone(), this.id, item, false, window, cx);
                                }
                            });
                        })
                        .child(note(format::duration(now.saturating_sub(job.started_ms) / 1000 * 1000), &theme))
                    }))
                    .into_any_element()
            }),
            DetailItem::MachineLoad => Some(match this.machine_load {
                Some(load) => stats(
                    vec![
                        ("Processor", load.cpu_busy_permille.map(|p| format!("{}%", p / 10)).unwrap_or_else(|| "…".into())),
                        ("Memory free", format!("{} of {}", format::bytes(load.memory_available), format::bytes(load.memory_total))),
                        ("Working", load.working.to_string()),
                    ],
                    &theme,
                )
                .into_any_element(),
                None => empty("Reading…", &theme).into_any_element(),
            }),
        };
        if let Some(body) = body {
            let number = |n: usize| Some(div().child(n.to_string()).into_any_element());
            let count = match item {
                DetailItem::Connectors if !connectors.is_empty() => number(connectors.len()),
                DetailItem::Outputs => number(delivered.len()),
                DetailItem::BackgroundTasks => number(background.len()),
                DetailItem::SideChats => number(related.iter().filter(|r| r.relation == Relation::SideChat).count()),
                // How many files and lines, on the heading; code, tests and
                // docs on hover.
                DetailItem::Changes if files > 0 => Some(
                    h_flex()
                        .id("details-changes-summary")
                        .gap_1p5()
                        .tooltip(tooltip(crate::review::breakdown_text(&changes)))
                        .child(files.to_string())
                        .child(div().text_color(theme.success).child(format!("+{additions}")))
                        .child(div().text_color(theme.danger).child(format!("−{deletions}")))
                        .into_any_element(),
                ),
                _ => None,
            };
            // A command that belongs to the whole item sits on its heading.
            let action = match item {
                DetailItem::Changes if files > 0 => Some(
                    Button::new("details-review")
                        .xsmall()
                        .ghost()
                        .icon(Lucide::FileDiff)
                        .label("Review")
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::ToggleReview), cx))
                        .into_any_element(),
                ),
                DetailItem::Connectors => Some(
                    Button::new("details-connectors-add")
                        .xsmall()
                        .ghost()
                        .icon(if connectors.is_empty() { IconName::Plus } else { IconName::Settings })
                        .label(if connectors.is_empty() { "Add…" } else { "Manage" })
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::OpenSettings), cx))
                        .into_any_element(),
                ),
                _ => None,
            };
            rows.push(row(item, view.clone(), this.details_folded.contains(&item), count, action, &theme, body, window, cx));
        }
    }
    // The header already names the thread: the items start at once, set
    // apart by space; choosing them comes last.
    v_flex()
        .gap_4()
        .children(rows)
        .child(
            h_flex().child(
                Button::new("details-customize")
                    .xsmall()
                    .ghost()
                    .icon(Lucide::ListFilter)
                    .label(t!("thread_details.customize"))
                    .tooltip("Choose and order these items (Settings › Chat)")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::OpenSettings), cx)),
            ),
        )
        .into_any_element()
}

/// The Changes surface: the files changed in the thread's folder.
pub(crate) fn changes(this: &ThreadView, cx: &mut Context<ThreadView>) -> AnyElement {
    let theme = cx.theme().clone();
    let files: Vec<FileChange> = this.app.read(cx).state().workspace.get(&this.id).cloned().unwrap_or_default();
    let (app, id) = (this.app.clone(), this.id);
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .pb_1()
                .child({
                    let breakdown: SharedString = crate::review::breakdown_text(&files).into();
                    div()
                        .id("changes-count")
                        .flex_1()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .when(!files.is_empty(), |el| {
                            el.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(breakdown.clone()).build(window, cx))
                        })
                        .child(format!("{} changed", files.len()))
                })
                .child(Button::new("changes-review").small().outline().icon(Lucide::FileDiff).label("Open review").on_click(move |_, window, cx| {
                    crate::review::open_at(app.clone(), id, None, window, cx)
                })),
        )
        .when(files.is_empty(), |el| el.child(div().text_sm().text_color(theme.muted_foreground).child("Nothing changed in this thread’s folder.")))
        .children(files.iter().map(|f| {
            h_flex()
                .gap_2()
                .text_xs()
                .child(div().flex_1().min_w_0().truncate().font_family(theme.mono_font_family.clone()).child(f.path.clone()))
                .child(div().text_color(theme.success).child(format!("+{}", f.additions)))
                .child(div().text_color(theme.danger).child(format!("−{}", f.deletions)))
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{context_percent, outputs, plan_progress, previous_agents};
    use orbit_proto::*;

    fn item(id: u64, body: ItemBody) -> Item {
        Item { id: ItemId(id), turn: 1, status: ItemStatus::Done, body }
    }

    #[test]
    fn the_card_reads_progress_context_and_earlier_agents() {
        let step = |text: &str, state| PlanStep { text: text.into(), state };
        let items = vec![
            item(1, ItemBody::Plan { steps: vec![step("a", StepState::Done)] }),
            item(2, ItemBody::Handoff(Handoff { from: "Claude Code".into(), to: "Codex".into(), ..Default::default() })),
            item(3, ItemBody::Plan { steps: vec![step("a", StepState::Done), step("b", StepState::Active), step("c", StepState::Pending)] }),
        ];
        assert_eq!(plan_progress(&items), Some((1, 3)), "the latest plan");
        assert_eq!(previous_agents(&items), ["Claude Code"]);
        assert_eq!(context_percent(&Usage { context_tokens: 50_000, context_window: 200_000, ..Default::default() }), Some(25));
        assert_eq!(context_percent(&Usage::default()), None);
    }

    #[test]
    fn outputs_list_sent_files_and_pages_newest_first() {
        let file = |name: &str, mime: &str| Attachment { name: name.into(), mime: mime.into(), hash: "h".into(), size: 3 };
        let items = vec![
            item(1, ItemBody::Delivery(Delivery { kind: DeliveryKind::Files, title: "Logs".into(), text: String::new(), attachments: vec![file("a.log", "text/plain"), file("b.log", "text/plain")] })),
            item(2, ItemBody::Delivery(Delivery { kind: DeliveryKind::Message, title: String::new(), text: "hi".into(), attachments: Vec::new() })),
            item(3, ItemBody::Delivery(Delivery { kind: DeliveryKind::Html, title: "Chart".into(), text: String::new(), attachments: vec![file("page.html", "text/html")] })),
        ];
        let names: Vec<String> = outputs(&items).into_iter().map(|(label, _)| label).collect();
        assert_eq!(names, ["Chart", "a.log", "b.log"], "pages by title, files by name, newest delivery first");
    }
}
