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
/// focused) and its body. Items are set apart by space, not rules.
#[allow(clippy::too_many_arguments)]
fn row(
    item: DetailItem,
    view: WeakEntity<ThreadView>,
    folded: bool,
    count: Option<usize>,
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
    let click = fold.clone();
    v_flex()
        .id(SharedString::from(format!("detail-{item:?}")))
        .gap_1()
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
            crate::ui::focusable_row(h_flex().id(SharedString::from(format!("detail-head-{item:?}"))), &head_focus, fold, theme)
                .gap_1()
                // The label stays on the panel's edge; the ring and hover
                // reach past it.
                .px_1()
                .mx_neg_1()
                .rounded(theme.radius)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .hover(|s| s.text_color(theme.foreground))
                .on_click(move |_, window, cx| click(window, cx))
                .child(div().flex_1().min_w_0().truncate().child(item.label()))
                .when_some(count, |el, n| el.child(n.to_string()))
                .child(Icon::new(if folded { IconName::ChevronRight } else { IconName::ChevronDown }).xsmall()),
        )
        .when(!folded, |el| el.child(body))
        .into_any_element()
}

fn line(text: impl Into<SharedString>) -> Div {
    div().text_sm().min_w_0().child(text.into())
}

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
    // "On this computer" mid-sentence; another host by its name.
    let host = {
        let entry = this.app.read(cx).active_entry();
        if entry.is_local() && entry.name.trim().is_empty() { "On this computer".to_owned() } else { format!("On {}", entry.label()) }
    };
    // A folder that isn't a git repository has no branch to show and
    // nothing to commit, push or open a pull request from.
    let no_git = git.as_ref().is_some_and(|g| !g.repo);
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
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |this, cx| this.open_linked(id, window, cx));
        }
    };
    for item in shown {
        let body: Option<AnyElement> = match item {
            DetailItem::Environment => Some(
                v_flex()
                    .child(match &thread.workspace.worktree {
                        // Its folder's name; the whole path on hover.
                        Some(path) => {
                            let full: SharedString = path.clone().into();
                            let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
                            line(format!("Worktree · {name}"))
                                .id("details-worktree")
                                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx))
                                .into_any_element()
                        }
                        None => line("The project’s checkout").into_any_element(),
                    })
                    .child(div().text_xs().text_color(theme.muted_foreground).child(host.clone()))
                    .into_any_element(),
            ),
            DetailItem::OpenIn => Some(
                h_flex()
                    .child(
                        Button::new("details-open-in")
                            .small()
                            .ghost()
                            .icon(Lucide::SquareCode)
                            .label(crate::files::editor::open_label(cx))
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::OpenInEditor), cx)),
                    )
                    .into_any_element(),
            ),
            DetailItem::Scripts if !targets.is_empty() => Some(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(targets.iter().map(|name| {
                        let (project, name) = (thread.project.map(|p| p.0).unwrap_or_default(), name.clone());
                        Button::new(SharedString::from(format!("details-run-{name}"))).small().ghost().icon(Lucide::Play).label(name.clone()).on_click(
                            move |_, window, cx| {
                                window.dispatch_action(Box::new(crate::project::scripts::RunProjectTarget { project, name: name.clone() }), cx)
                            },
                        )
                    }))
                    .into_any_element(),
            ),
            DetailItem::Scripts => None,
            DetailItem::Branch if no_git => None,
            DetailItem::Branch => {
                let branch = git.as_ref().and_then(|g| g.branch.clone()).or_else(|| thread.workspace.branch.clone());
                branch.map(|b| {
                    let sync = git.as_ref().map(|g| format!(" · ↑{} ↓{}", g.ahead, g.behind)).unwrap_or_default();
                    line(format!("{b}{sync}")).into_any_element()
                })
            }
            DetailItem::GitActions => Some(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(Button::new("details-review").small().ghost().icon(Lucide::FileDiff).label("Review").on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::actions::ToggleReview), cx)
                    }))
                    .when(!no_git, |el| {
                        let (commit, push, pr) = (view.clone(), view.clone(), view.clone());
                        el.child(Button::new("details-commit").small().ghost().icon(Lucide::GitCommitHorizontal).label("Commit…").on_click(
                            move |_, window, cx| {
                                let _ = commit.update(cx, |this, cx| this.ship_action(crate::forge::ShipAction::Commit, window, cx));
                            },
                        ))
                        .child(Button::new("details-push").small().ghost().icon(Lucide::ArrowUp).label("Push").on_click(move |_, window, cx| {
                            let _ = push.update(cx, |this, cx| this.ship_action(crate::forge::ShipAction::Push, window, cx));
                        }))
                        .child(Button::new("details-pr").small().ghost().icon(Lucide::GitPullRequest).label("Pull request…").on_click(
                            move |_, window, cx| {
                                let _ = pr.update(cx, |this, cx| this.ship_action(crate::forge::ShipAction::CreatePullRequest, window, cx));
                            },
                        ))
                    })
                    .into_any_element(),
            ),
            DetailItem::Changes => {
                let (files, add, del) = match &git {
                    Some(g) if g.changed > 0 => (g.changed as usize, g.additions, g.deletions),
                    _ => (changes.len(), changes.iter().map(|f| f.additions).sum(), changes.iter().map(|f| f.deletions).sum()),
                };
                // Code, tests and docs, from the live file list.
                let breakdown: SharedString = crate::review::breakdown_text(&changes).into();
                Some(
                    h_flex()
                        .id("details-changes-summary")
                        .gap_2()
                        .when(!changes.is_empty(), |el| {
                            el.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(breakdown.clone()).build(window, cx))
                        })
                        .child(line(if files == 0 { "No changes".to_owned() } else { format!("{files} file{}", if files == 1 { "" } else { "s" }) }))
                        .when(files > 0, |el| {
                            el.child(div().text_xs().text_color(theme.success).child(format!("+{add}")))
                                .child(div().text_xs().text_color(theme.danger).child(format!("−{del}")))
                                .child({
                                    let view = view.clone();
                                    Button::new("details-changes").xsmall().ghost().label("Show").on_click(move |_, window, cx| {
                                        let _ = view.update(cx, |this, cx| this.open_surface(super::right_panel::Surface::Changes, window, cx));
                                    })
                                })
                        })
                        .into_any_element(),
                )
            }
            DetailItem::Servers => {
                let servers: Vec<String> = this.servers.iter().filter(|s| s.thread == Some(this.id)).map(|s| format!("localhost:{} · {}", s.port, s.process)).collect();
                (!servers.is_empty()).then(|| v_flex().children(servers.into_iter().map(line)).into_any_element())
            }
            DetailItem::Automations => (!automations.is_empty()).then(|| v_flex().children(automations.iter().cloned().map(line)).into_any_element()),
            DetailItem::Lineage => {
                let mut list = v_flex().gap_0p5();
                let mut any = false;
                for r in related.iter().filter(|r| r.relation != Relation::SideChat) {
                    any = true;
                    list = list.child(link_row(("lineage", r.thread.0), r.relation.label(), &r.label, r.running, &theme).on_click(open_thread(r.thread)));
                }
                for (id, title, running) in &subagents {
                    any = true;
                    let (view, id) = (view.clone(), *id);
                    list = list.child(link_row(("lineage-sub", id.0), "Subagent", title, *running, &theme).on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.open_subagent(id, window, cx));
                    }));
                }
                for agent in previous_agents(&items) {
                    any = true;
                    list = list.child(h_flex().gap_2().text_sm().child(div().w(rems(6.)).text_xs().text_color(theme.muted_foreground).child("Earlier agent")).child(agent));
                }
                any.then(|| list.into_any_element())
            }
            DetailItem::SideChats => {
                let chats: Vec<&super::linked::Related> = related.iter().filter(|r| r.relation == Relation::SideChat).collect();
                (!chats.is_empty()).then(|| {
                    let running = chats.iter().filter(|r| r.running).count();
                    v_flex()
                        .gap_0p5()
                        .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{} · {running} running", chats.len())))
                        .children(chats.iter().map(|r| link_row(("side", r.thread.0), "Side chat", &r.label, r.running, &theme).on_click(open_thread(r.thread))))
                        .into_any_element()
                })
            }
            DetailItem::Tasks => plan_progress(&items).map(|(done, all)| line(format!("{done} of {all} steps done")).into_any_element()),
            DetailItem::Usage => {
                let input = usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens;
                Some(
                    line(if input + usage.output_tokens == 0 && usage.cost_micros == 0 {
                        "No usage yet".to_owned()
                    } else {
                        format!(
                            "{} in · {} out{}",
                            format::tokens(input),
                            format::tokens(usage.output_tokens),
                            if usage.cost_micros > 0 { format!(" · {}", format::cost(usage.cost_micros)) } else { String::new() }
                        )
                    })
                    .into_any_element(),
                )
            }
            DetailItem::Context => context_percent(&usage).map(|_| {
                h_flex()
                    .gap_2()
                    .child(crate::ui::ContextMeter::new("details-context", usage))
                    .child(line(format!("{} of {} tokens", format::tokens(usage.context_tokens), format::tokens(usage.context_window))))
                    .into_any_element()
            }),
            DetailItem::Connectors => Some(if connectors.is_empty() {
                h_flex()
                    .gap_2()
                    .child(div().flex_1().text_sm().text_color(theme.muted_foreground).child("No MCP servers"))
                    .child(Button::new("details-connectors-add").xsmall().ghost().label("Add server…").on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::actions::OpenSettings), cx)
                    }))
                    .into_any_element()
            } else {
                v_flex()
                    .gap_0p5()
                    .children(connectors.iter().map(|s| {
                        let kind = match s.transport {
                            McpTransport::Stdio { .. } => "Local",
                            McpTransport::Http { .. } => "Remote",
                        };
                        h_flex()
                            .id(SharedString::from(format!("details-mcp-{}", s.name)))
                            .gap_2()
                            .text_sm()
                            .tooltip({
                                let summary: SharedString = s.transport.summary().into();
                                move |window, cx| gpui_kit::component::tooltip::Tooltip::new(summary.clone()).build(window, cx)
                            })
                            .child(Icon::new(Lucide::Plug).xsmall().text_color(theme.muted_foreground))
                            .child(div().flex_1().min_w_0().truncate().child(s.name.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(kind))
                    }))
                    .into_any_element()
            }),
            DetailItem::Outputs => (!delivered.is_empty()).then(|| {
                v_flex()
                    .gap_0p5()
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
                        h_flex()
                            .id(("details-output", n))
                            .gap_2()
                            .px_1()
                            .mx_neg_1()
                            .rounded(theme.radius)
                            .text_sm()
                            .cursor_default()
                            .hover(|s| s.bg(theme.muted))
                            .on_click(move |_, window, cx| {
                                let _ = view.update(cx, |this, cx| this.open_attachment(attachment.clone(), window, cx));
                            })
                            .child(Icon::new(icon).xsmall().text_color(theme.muted_foreground))
                            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(format::bytes(size)))
                    }))
                    .into_any_element()
            }),
            DetailItem::BackgroundTasks => (!background.is_empty()).then(|| {
                v_flex()
                    .gap_0p5()
                    .children(background.iter().map(|job| {
                        let (view, item, kind) = (view.clone(), job.item, job.kind);
                        let icon = match job.kind {
                            ToolKind::Task => Icon::new(IconName::Bot),
                            ToolKind::Command => Icon::new(Lucide::Terminal),
                            _ => Icon::new(Lucide::Wrench),
                        };
                        h_flex()
                            .id(("details-bg", item.0))
                            .gap_2()
                            .px_1()
                            .mx_neg_1()
                            .rounded(theme.radius)
                            .text_sm()
                            .cursor_default()
                            .hover(|s| s.bg(theme.muted))
                            .on_click(move |_, window, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    if kind == ToolKind::Task {
                                        this.open_subagent(item, window, cx);
                                    } else {
                                        super::inspector::open(this.app.clone(), this.id, item, false, window, cx);
                                    }
                                });
                            })
                            .child(icon.xsmall().text_color(theme.muted_foreground))
                            .child(div().flex_1().min_w_0().truncate().child(job.title.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(format::duration(now.saturating_sub(job.started_ms) / 1000 * 1000)))
                    }))
                    .into_any_element()
            }),
            DetailItem::MachineLoad => Some(
                line(match this.machine_load {
                    Some(load) => format!(
                        "Processor {} · memory {} of {} free · {} working",
                        load.cpu_busy_permille.map(|p| format!("{}%", p / 10)).unwrap_or_else(|| "…".into()),
                        format::bytes(load.memory_available),
                        format::bytes(load.memory_total),
                        load.working
                    ),
                    None => "Reading…".to_owned(),
                })
                .into_any_element(),
            ),
        };
        if let Some(body) = body {
            let count = match item {
                DetailItem::Connectors => Some(connectors.len()).filter(|n| *n > 0),
                DetailItem::Outputs => Some(delivered.len()),
                DetailItem::BackgroundTasks => Some(background.len()),
                _ => None,
            };
            rows.push(row(item, view.clone(), this.details_folded.contains(&item), count, &theme, body, window, cx));
        }
    }
    // The header already names the thread: the items start at once, set
    // apart by space; choosing them comes last.
    v_flex()
        .gap_4()
        .children(rows)
        .child(
            div().child(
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

fn link_row(id: impl Into<ElementId>, kind: &str, title: &str, running: bool, theme: &gpui_kit::component::Theme) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_2()
        .px_1()
        .mx_neg_1()
        .rounded(theme.radius)
        .text_sm()
        .cursor_default()
        .hover(|s| s.bg(theme.muted))
        .child(div().flex_none().w(rems(6.)).text_xs().text_color(theme.muted_foreground).child(kind.to_owned()))
        .child(div().flex_1().min_w_0().truncate().child(title.to_owned()))
        .when(running, |el| el.child(Icon::new(IconName::LoaderCircle).xsmall().text_color(theme.muted_foreground)))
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
