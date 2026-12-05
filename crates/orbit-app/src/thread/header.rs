//! The thread's header: its status, its title, where it works (project ·
//! branch · model) and its controls.
//!
//! * The title is the thread menu's button: a click opens the menu (a
//!   chevron shows on hover and focus), a double-click renames the thread in
//!   place (Enter or leaving the field saves, Escape cancels), and a
//!   right-click on the title area opens the same menu.
//! * The toolbar keeps what the thread needs next in sight: where its work
//!   stands (the ship pill), a suggested preview, its run target, its
//!   links (once it has any), the editor, Review and the right panel.
//!   Find, the files, the preview browser, the details, the related
//!   threads, the team and the setup a project lacks (a run target, a
//!   repository, a first link) wait in More, with their shortcuts. The
//!   context meter and the cost are the composer's and the details' to
//!   show.
//! * The title truncates before the toolbar; the toolbar never shrinks.
//! * Below [`COMPACT_BELOW`] of header width (a narrow window, tiles, a
//!   panel beside the thread) the controls drop their labels and keep their
//!   icons and tooltips. The width is measured as the header lays out.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::{FindInThread, ThreadView, ThreadViewEvent, display_title};
use crate::actions::ToggleBrowser;
use crate::assets::Lucide;
use crate::forge::{ShipAction, ShipPill};
use crate::{t, ui};
use crate::ui::NamedTooltip as _;

/// Below this width the header's controls show icons only.
pub(super) const COMPACT_BELOW: Pixels = px(720.);

/// What the header keeps between renders.
#[derive(Default)]
pub(super) struct HeaderState {
    /// The title field while renaming in place.
    rename: Option<Rename>,
    /// Whether the header was narrower than [`COMPACT_BELOW`] when it last
    /// laid out.
    compact: Rc<Cell<bool>>,
}

struct Rename {
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// Whether a header this wide shows icons only.
pub(super) fn is_compact(width: Pixels) -> bool {
    width < COMPACT_BELOW
}

impl ThreadView {
    /// Turns the title into a field holding it, selected.
    pub(super) fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.thread(cx).map(|t| t.title.clone()) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.finish_rename(true, window, cx),
            _ => {}
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.header.rename = Some(Rename { input, _subscription: subscription });
        cx.notify();
    }

    /// Ends renaming: saves a changed, non-empty title, or puts the old one
    /// back.
    fn finish_rename(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.header.rename.take() else { return };
        let title = rename.input.read(cx).value().trim().to_owned();
        let unchanged = self.thread(cx).is_some_and(|t| t.title == title);
        if save && !title.is_empty() && !unchanged {
            let id = self.id;
            let patch = ThreadPatch { title: Some(title), ..Default::default() };
            self.app.update(cx, |app, cx| app.run(Command::UpdateThread { id, patch }, window, cx));
        }
        if rename.input.read(cx).focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let compact = self.header.compact.get();
        let preview_button = self.render_preview_suggestion(compact, cx);
        let tasks_button = self.tasks_button(compact, cx);
        let more = self.render_more(cx);
        let title = self.render_title(cx);
        let state = self.app.read(cx).state();
        let Some(thread) = state.threads.get(&self.id) else { return div().into_any_element() };
        let project = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p));
        let model = ui::model_label(&thread.config, &state.providers);
        let id = self.id;
        let view = cx.entity().downgrade();
        let measured = self.header.compact.clone();
        let measuring = cx.entity().downgrade();
        let path = project.map(|p| p.path.clone());
        let (menu_thread, menu_path, menu_app) = (thread.clone(), path.clone(), self.app.clone());
        let title_menu = cx.entity().downgrade();
        // A folder without git offers "Create repository" in More; the pill
        // still shows while git works (the init itself).
        let ship = self
            .ship
            .clone()
            .filter(|_| project.is_some())
            .filter(|s| s.stage != ShipStage::NoRepo || crate::forge::activity::get(id, cx).is_some());
        // With no run target yet, adding one waits in More.
        let runs = if state.targets_of(id).is_empty() { None } else { crate::project::runs::header_control(&self.app, id, compact, cx) };
        h_flex()
            .id("thread-header")
            .relative()
            .h_11()
            .flex_none()
            .px_4()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            // Measures the header: crossing the threshold redraws it with or
            // without labels.
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let compact = is_compact(bounds.size.width);
                        if measured.get() != compact {
                            measured.set(compact);
                            let view = measuring.clone();
                            window.defer(cx, move |_, cx| {
                                let _ = view.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(ui::StatusGlyph::new(("thread-status", id.0), thread, state))
            .child(
                v_flex()
                    .id("thread-title-area")
                    .min_w_0()
                    .flex_1()
                    .child(title)
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .when_some(project, |el, p| el.child(div().min_w_0().truncate().child(p.name.clone())))
                            // A scratch thread has no repository: no branch to show or switch.
                            .when(project.is_some(), |el| {
                                let git = state.git.get(&WorkspaceRoot::Thread(id));
                                let spoken = match (git, &thread.workspace.branch) {
                                    (Some(summary), _) if summary.repo => format!("Branch: {}", crate::project::describe(summary)),
                                    (_, Some(branch)) => format!("Branch: on {branch}"),
                                    _ => "Branch".to_owned(),
                                };
                                el.child("·").child(div().flex_none().child(crate::forge::branches::control(
                                    &self.app,
                                    id,
                                    crate::project::GitBadge::new(("thread-git", id.0), git)
                                        .fallback_branch(thread.workspace.branch.clone())
                                        .compact(),
                                    spoken,
                                    cx,
                                )))
                            })
                            .when(project.is_none(), |el| el.child(t!("thread_header.scratch")))
                            .when(!compact, |el| el.child("·").child(div().min_w_0().truncate().child(model))),
                    )
                    // Right-click on the title area: the thread menu.
                    .context_menu(move |menu, _, cx| thread_menu(&title_menu, &menu_app, menu, &menu_thread, menu_path.clone(), cx)),
            )
            // The toolbar: where the work stands and what to do next, then
            // the tools; the rest waits in More. It never shrinks: the title
            // truncates first.
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .when_some(ship, |el, state| {
                        let view = view.clone();
                        el.child(ShipPill::new(("ship-pill", id.0), state).git(id).loading(self.ship_busy).on_action(move |action, window, cx| {
                            let _ = view.update(cx, |this, cx| this.ship_action(action, window, cx));
                        }))
                    })
                    .children(tasks_button)
                    .children(preview_button)
                    .children(runs)
                    .children(crate::forge::links::button(&self.app, id, cx))
                    .children(crate::files::editor::thread_folder(thread, &state.projects).map(|folder| open_control(id, folder, cx)))
                    .child(
                        Button::new("review")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::FileDiff))
                            .when(!compact, |b| b.label(t!("thread_header.review")))
                            .tooltip_with_action(t!("thread_header.review_changes"), &crate::actions::ToggleReview, Some("Workspace"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ThreadViewEvent::Review))),
                    )
                    .child(more)
                    .child(
                        Button::new("toggle-right-panel")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::PanelRight))
                            .selected(self.right.shown())
                            .named_tooltip_with_action(t!("thread_header.right_panel"), &crate::actions::ToggleRightPanel, Some("Thread"))
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_right_panel(window, cx))),
                    ),
            )
            .into_any_element()
    }

    /// The title: the thread menu's button, or the field renaming it.
    fn render_title(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(rename) = &self.header.rename {
            return div()
                .id("thread-title-rename")
                .w_full()
                .max_w(rems(32.))
                .on_action(cx.listener(|this, _: &Escape, window, cx| this.finish_rename(false, window, cx)))
                .child(Input::new(&rename.input).xsmall())
                .into_any_element();
        }
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let Some(thread) = state.threads.get(&self.id) else { return div().into_any_element() };
        let title = display_title(thread).to_owned();
        let path = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.path.clone());
        let (menu_thread, menu_view, menu_app) = (thread.clone(), cx.entity().downgrade(), self.app.clone());
        h_flex()
            .id("thread-title-wrap")
            .min_w_0()
            .max_w_full()
            // The second click of a double-click renames; the menu the first
            // one opened goes with the button.
            // (In the capture phase: the button under it takes the press.)
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if event.button == MouseButton::Left && event.click_count == 2 {
                    this.start_rename(window, cx);
                }
            }))
            .child(
                // A block that may shrink: the menu's trigger box inside it
                // takes its width, so a long title truncates here instead of
                // running under the toolbar (as a flex item the trigger box
                // would keep the whole title's width as its minimum).
                div().min_w_0().child(
                    Button::new("thread-title")
                        .ghost()
                        .xsmall()
                        .group("thread-title")
                        .min_w_0()
                        .justify_start()
                        .gap_1()
                        // The text, not the button's padding, sits on the
                        // leading edge of the line below it.
                        .ml_neg_1()
                        .accessibility_label(format!("Thread actions for {title}"))
                        .child(div().min_w_0().truncate().text_sm().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(
                            div()
                                .flex_none()
                                .invisible()
                                .group_hover("thread-title", |s| s.visible())
                                .child(Icon::new(IconName::ChevronDown).xsmall().text_color(theme.muted_foreground)),
                        )
                        .dropdown_menu(move |menu, _, cx| thread_menu(&menu_view, &menu_app, menu, &menu_thread, path.clone(), cx)),
                ),
            )
            // Issue and pull request numbers in the title open what they name.
            .children(title_links(display_title(thread), &thread.links).into_iter().map(|link| {
                let (view, url) = (cx.weak_entity(), link.url.clone());
                let surface = match link.kind {
                    LinkKind::PullRequest => super::right_panel::Surface::PullRequest(url),
                    LinkKind::Issue => super::right_panel::Surface::Issue(url),
                };
                Button::new(SharedString::from(format!("title-link-{}", link.key)))
                    .ghost()
                    .xsmall()
                    .flex_none()
                    .label(link.key.clone())
                    .text_color(theme.primary)
                    .tooltip(if link.title.is_empty() { link.url.clone() } else { link.title.clone() })
                    .on_click(move |_, window, cx| {
                        let surface = surface.clone();
                        let _ = view.update(cx, |this, cx| this.open_surface(surface, window, cx));
                    })
            }))
            .into_any_element()
    }

    /// More: the header's less frequent commands, each with its shortcut,
    /// the panels it toggles checked. Find, the files, the preview browser
    /// and the details; the related threads and the team; and the setup a
    /// project still lacks (a run target, a repository, a first link).
    fn render_more(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let state = self.app.read(cx).state();
        let id = self.id;
        let project = state.threads.get(&id).and_then(|t| t.project);
        let files_open = self.panels.files.read(cx).is_open();
        let browser_open = self.browser_open;
        let details_open = self.right.showing(&super::right_panel::Surface::Details);
        let related = super::linked::related(self, cx);
        let subagents: Vec<(ItemId, String, bool)> = state
            .timeline(id)
            .map(|t| {
                t.items()
                    .iter()
                    .filter_map(|i| match &i.body {
                        ItemBody::Tool(c) if c.kind == ToolKind::Task => Some((
                            i.id,
                            if c.title.is_empty() { t!("thread_header.subagent").to_owned() } else { c.title.clone() },
                            i.status == ItemStatus::Streaming,
                        )),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let team = state.teams.values().find(|t| t.architect == id || t.worker_of(id).is_some()).map(|t| (t.id, t.notes.len()));
        let add_target = project.filter(|_| state.targets_of(id).is_empty());
        let no_repo = project.is_some() && self.ship.as_ref().is_some_and(|s| s.stage == ShipStage::NoRepo);
        let first_link = crate::forge::links::offers_first_link(&self.app, id, cx);
        let (app, workspace) = (self.app.clone(), self.workspace.clone());
        Button::new("thread-more")
            .ghost()
            .small()
            .icon(IconName::Ellipsis)
            .tooltip(t!("thread_header.more"))
            .accessibility_label("More thread commands")
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, window, cx| {
                let on = |f: fn(&mut ThreadView, &mut Window, &mut Context<ThreadView>)| {
                    let view = view.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        let _ = view.update(cx, |this, cx| f(this, window, cx));
                    }
                };
                let mut menu = menu
                    .item(
                        PopupMenuItem::new(t!("thread_header.find_in_thread"))
                            .icon(IconName::Search)
                            .action(Box::new(FindInThread))
                            .on_click(on(|this, window, cx| this.open_find(window, cx))),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("thread_header.files"))
                            .icon(Icon::new(Lucide::FolderTree))
                            .checked(files_open)
                            .action(Box::new(crate::files::ToggleFiles))
                            .on_click(on(|this, window, cx| this.toggle_files(&crate::files::ToggleFiles, window, cx))),
                    )
                    .item(
                        PopupMenuItem::new(t!("thread_header.preview_browser"))
                            .icon(IconName::Globe)
                            .checked(browser_open)
                            .action(Box::new(ToggleBrowser))
                            .on_click(on(|this, window, cx| this.toggle_browser(window, cx))),
                    )
                    .item(
                        PopupMenuItem::new(t!("thread_header.thread_details"))
                            .icon(Icon::new(Lucide::Info))
                            .checked(details_open)
                            .action(Box::new(super::right_panel::ToggleThreadDetails))
                            .on_click(on(|this, window, cx| this.toggle_details(&super::right_panel::ToggleThreadDetails, window, cx))),
                    );
                let count = related.len() + subagents.len();
                if count > 0 {
                    let running = related.iter().filter(|r| r.running).count() + subagents.iter().filter(|s| s.2).count();
                    let label = if running > 0 { format!("Related threads · {running} running") } else { format!("Related threads · {count}") };
                    let (related, subagents, view) = (related.clone(), subagents.clone(), view.clone());
                    menu = menu.separator().submenu_with_icon(Some(Icon::new(Lucide::GitFork)), label, window, cx, move |menu, _, _| {
                        related_menu(menu, &view, &related, &subagents)
                    });
                }
                if let Some((team, notes)) = team {
                    let (notes_app, workspace) = (app.clone(), workspace.clone());
                    let notes_label = if notes == 0 {
                        format!("{}…", t!("thread_header.team_notes"))
                    } else {
                        format!("{} ({notes})…", t!("thread_header.team_notes"))
                    };
                    menu = menu
                        .separator()
                        .item(PopupMenuItem::new(notes_label).icon(Icon::new(Lucide::Layers)).on_click(move |_, window, cx| {
                            let app = notes_app.clone();
                            let board = cx.new(|cx| crate::teams::NotesBoard::new(app, team, window, cx));
                            window.open_sheet_at(gpui_kit::component::Placement::Right, cx, move |sheet, _, _| {
                                sheet.size(rems(30.)).resizable(true).title(t!("thread_header.team_notes")).child(board.clone())
                            });
                        }))
                        .item(PopupMenuItem::new(t!("thread_header.open_team_page")).on_click(move |_, window, cx| {
                            crate::teams::open_team(&workspace, team, window, cx);
                        }));
                }
                if add_target.is_some() || no_repo || first_link {
                    menu = menu.separator();
                }
                if let Some(project) = add_target {
                    let app = app.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t!("thread_header.add_run_target"))
                            .icon(IconName::Plus)
                            .on_click(move |_, window, cx| crate::project::scripts::open_editor(&app, project, None, window, cx)),
                    );
                }
                if no_repo {
                    menu = menu.item(
                        PopupMenuItem::new(t!("thread_header.create_repository"))
                            .icon(Icon::new(Lucide::GitBranch))
                            .on_click(on(|this, window, cx| this.ship_action(ShipAction::Init, window, cx))),
                    );
                }
                // The links button shows once there is a link; the first is
                // linked from here.
                if first_link {
                    let app = app.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t!("thread_header.link_pull_request"))
                            .icon(Icon::new(Lucide::Link))
                            .on_click(move |_, window, cx| crate::forge::links::open(&app, id, window, cx)),
                    );
                }
                menu
            })
            .into_any_element()
    }

    /// "Open preview localhost:3000": once the agent or the terminal printed
    /// an address and the preview is closed, the one step that shows it.
    /// The preview browser's own toggle is in More.
    fn render_preview_suggestion(&self, compact: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let url = self.urls.latest().filter(|_| !self.browser_open).cloned()?;
        let host = orbit_browser::host_label(&url);
        // No engine embeds a page (Wayland without Chrome): the address opens in the browser.
        let embeds = orbit_browser::embeds_pages(cx);
        Some(
            Button::new("open-preview")
                .ghost()
                .small()
                .icon(if embeds { IconName::Globe } else { IconName::ExternalLink })
                .when(!compact, |b| b.label(if embeds { format!("Open preview {host}") } else { format!("Open {host}") }))
                .tooltip(if embeds { format!("Show {url} beside the conversation") } else { format!("Open {url} in your browser") })
                .on_click(cx.listener(move |this, _, window, cx| this.open_preview(url.clone(), window, cx)))
                .into_any_element(),
        )
    }
}

/// The related threads, in More: the parent, forks, threads started here
/// and side chats, then the subagents, each opening where it lives.
fn related_menu(
    mut menu: PopupMenu,
    view: &WeakEntity<ThreadView>,
    related: &[super::linked::Related],
    subagents: &[(ItemId, String, bool)],
) -> PopupMenu {
    for r in related {
        let (view, id) = (view.clone(), r.thread);
        let label = format!("{} · {}{}", r.relation.label(), r.label, if r.running { " (running)" } else { "" });
        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
            let _ = view.update(cx, |this, cx| this.open_linked(id, window, cx));
        }));
    }
    if !subagents.is_empty() && !related.is_empty() {
        menu = menu.separator();
    }
    for (item, title, running) in subagents {
        let (view, item) = (view.clone(), *item);
        let label = format!("Subagent · {title}{}", if *running { " (running)" } else { "" });
        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
            let _ = view.update(cx, |this, cx| this.open_subagent(item, window, cx));
        }));
    }
    menu
}

/// Open in the editor: the button opens the thread's folder in the one in
/// use (Ctrl/Cmd+O), its menu in another (kept from then on), a terminal
/// or the file manager.
fn open_control(id: ThreadId, folder: std::path::PathBuf, cx: &App) -> AnyElement {
    use gpui_kit::component::button::DropdownButton;
    let label = crate::files::editor::open_label(cx);
    let open = folder.clone();
    let button = Button::new(("open-in-editor", id.0))
        .ghost()
        .small()
        .icon(Icon::new(Lucide::SquareCode))
        .named_tooltip_with_action(label, &crate::actions::OpenInEditor, Some("Workspace"))
        .on_click(move |_, _, cx| crate::files::editor::open_folder(&open, cx));
    DropdownButton::new(("open-with", id.0))
        .ghost()
        .small()
        .button(button)
        .menu_accessibility_label(t!("thread_header.open_with"))
        .dropdown_menu(move |menu, _, cx| crate::files::editor::open_with_menu(menu, &folder, cx))
        .into_any_element()
}

/// The thread menu, as the sidebar shows it, and what only the header
/// offers.
fn thread_menu(
    view: &WeakEntity<ThreadView>,
    app: &Entity<crate::app_state::AppState>,
    menu: PopupMenu,
    thread: &Thread,
    project_path: Option<String>,
    cx: &App,
) -> PopupMenu {
    let view = view.clone();
    crate::thread_menu::build(menu, app, thread, project_path, cx).separator().item(
        PopupMenuItem::new(t!("thread_header.copy_as_markdown")).on_click(move |_, window, cx| {
            let _ = view.update(cx, |this, cx| this.copy_markdown(window, cx));
        }),
    )
}

#[cfg(test)]
mod tests {
    use gpui_kit::px;

    use super::{COMPACT_BELOW, is_compact};

    #[test]
    fn the_header_drops_labels_below_its_threshold() {
        assert!(is_compact(px(560.)));
        assert!(is_compact(COMPACT_BELOW - px(1.)));
        assert!(!is_compact(COMPACT_BELOW));
        assert!(!is_compact(px(1200.)));
    }
}

/// The thread's links whose key (`#12`, `!4`, `ENG-7`) is a word of `title`.
pub fn title_links<'a>(title: &str, links: &'a [ThreadLink]) -> Vec<&'a ThreadLink> {
    let words: Vec<&str> = title.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | ':' | ';')).collect();
    links.iter().filter(|l| !l.key.is_empty() && words.contains(&l.key.as_str())).collect()
}

#[cfg(test)]
mod title_link_tests {
    use super::title_links;
    use orbit_proto::*;

    #[test]
    fn refs_in_the_title_name_the_threads_links() {
        let link = |key: &str| ThreadLink { kind: LinkKind::Issue, url: format!("https://x/{key}"), key: key.into(), title: String::new(), manual: false };
        let links = [link("#12"), link("#1"), link("ENG-7")];
        let found: Vec<&str> = title_links("Fix login loop (#12), ENG-7", &links).iter().map(|l| l.key.as_str()).collect();
        assert_eq!(found, ["#12", "ENG-7"], "#1 is not a word of the title");
    }
}
