//! Home: start a thread. One focused task, one primary control.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::actions::*;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::composer::{Composer, ComposerEvent};
use crate::project::picker::{NewThreadFrom, Place, PickerEvent, WorkspacePicker};
use crate::shell::{Route, Workspace};
use crate::thread::display_title;
use crate::ui::StatusGlyph;
use crate::format;

pub struct HomeView {
    app: Entity<AppState>,
    workspace: WeakEntity<Workspace>,
    composer: Entity<Composer>,
    /// `None` until the user picks; then `Some(None)` means "no project".
    picked: Option<Option<ProjectId>>,
    config_touched: bool,
    sending: bool,
    /// Where the next thread works: the checkout, a new worktree or a
    /// previous one. Follows the project and Settings › Workspace until the
    /// user picks under the composer.
    picker: Entity<WorkspacePicker>,
    /// A prompt link that came before the host's first snapshot: opened
    /// once projects and agents are known.
    pending_link: Option<crate::instance::PromptLink>,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub fn new(app: Entity<AppState>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let defaults = crate::project::new_thread_config(&app, None, cx);
        let composer = cx.new(|cx| Composer::new(app.clone(), defaults, window, cx));
        let picker = cx.new(|cx| WorkspacePicker::new(app.clone(), window, cx));
        let subs = vec![
            cx.subscribe_in(&picker, window, |this, _, event: &PickerEvent, window, cx| match event {
                PickerEvent::Changed => this.sync_context(window, cx),
            }),
            cx.subscribe_in(&composer, window, |this, _, event: &ComposerEvent, window, cx| match event {
                ComposerEvent::Submit { text, attachments, background, .. } => {
                    this.start(text.clone(), attachments.clone(), *background, window, cx)
                }
                ComposerEvent::ConfigChanged(config) => {
                    this.config_touched = true;
                    let config = config.clone();
                    this.app.update(cx, |app, _| app.send(Command::SetDefaults { config }));
                }
                ComposerEvent::Stop | ComposerEvent::RevealItem(_) => {}
            }),
            cx.observe_in(&app, window, |this, app, window, cx| {
                if this.pending_link.is_some() && Self::state_arrived(&app, cx) {
                    let link = this.pending_link.take().expect("checked");
                    this.open_prompt_link(link, window, cx);
                }
                // Adopt the last used settings until the user changes them here.
                if !this.config_touched {
                    let project = this.project(cx);
                    let defaults = crate::project::new_thread_config(&app, project, cx);
                    this.composer.update(cx, |c, cx| c.set_config(defaults, cx));
                }
                this.sync_context(window, cx);
                cx.notify();
            }),
            cx.observe_global_in::<crate::settings::SettingsModel>(window, |this, window, cx| {
                this.sync_context(window, cx);
                cx.notify();
            }),
        ];
        let mut home = Self {
            app,
            workspace,
            composer,
            picked: None,
            config_touched: false,
            sending: false,
            picker,
            pending_link: None,
            _subscriptions: subs,
        };
        home.sync_context(window, cx);
        home
    }

    pub fn select_project(&mut self, project: Option<ProjectId>, window: &mut Window, cx: &mut Context<Self>) {
        self.picked = Some(project);
        // A project's own agent, unless the user picked one here.
        if !self.config_touched {
            let config = crate::project::new_thread_config(&self.app, project, cx);
            self.composer.update(cx, |c, cx| c.set_config(config, cx));
        }
        self.sync_context(window, cx);
        cx.notify();
    }

    /// Fills the composer from a prompt link: its prompt above what was
    /// typed, and the project, agent and model it names when this Orbit has
    /// them (what it can't match is said). Never sends; the access level is
    /// the project's own.
    pub fn open_prompt_link(&mut self, link: crate::instance::PromptLink, window: &mut Window, cx: &mut Context<Self>) {
        if !Self::state_arrived(&self.app, cx) {
            self.pending_link = Some(link);
            return;
        }
        let state = self.app.read(cx).state();
        let usual = crate::project::new_thread_config(&self.app, self.project(cx), cx);
        let resolved = crate::project::prompt_link::resolve(&link, &state.projects, &state.providers, &usual);
        if let Some(project) = resolved.project {
            self.select_project(project, window, cx);
        }
        if let Some((provider, instance, model)) = resolved.agent {
            let base = crate::project::new_thread_config(&self.app, self.project(cx), cx);
            let config = ThreadConfig { provider, instance, model, options: Vec::new(), ..base };
            self.config_touched = true;
            self.composer.update(cx, |c, cx| c.set_config(config, cx));
        }
        Composer::restore(&self.composer.clone(), &link.prompt, Vec::new(), window, cx);
        Composer::focus(&self.composer.clone(), window, cx);
        if !resolved.notes.is_empty() {
            use gpui_kit::component::notification::Notification;
            window.push_notification(Notification::info(resolved.notes.join("\n")).title("Opened the prompt link"), cx);
        }
        cx.notify();
    }

    /// Whether the host's state is here: its projects and agents (every
    /// snapshot lists the agents).
    fn state_arrived(app: &Entity<AppState>, cx: &App) -> bool {
        let app = app.read(cx);
        app.has_snapshot() || !app.state().providers.is_empty()
    }

    /// Sets the next thread up from `thread` ([`NewThreadFrom`]): in its
    /// worktree, or in a new one branching from its branch.
    pub fn start_from(&mut self, action: &NewThreadFrom, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.app.read(cx).state().threads.get(&ThreadId(action.thread)).cloned() else { return };
        self.select_project(thread.project, window, cx);
        let (place, base) = crate::project::picker::place_from(&thread, action.same_worktree);
        self.picker.update(cx, |picker, cx| picker.choose(place, base, window, cx));
    }

    fn sync_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project(cx);
        // A project's own choice, else Settings › Workspace's.
        let default_worktree = crate::project::worktree_by_default(&self.app, project, cx);
        let state = self.app.read(cx).state();
        let project = project.and_then(|id| state.projects.iter().find(|p| p.id == id));
        let context = Some(project.map(|_| "Current checkout".to_owned()).unwrap_or_else(|| "Scratch folder".into()));
        let project_id = project.map(|p| p.id);
        let base_branch = project.and_then(|p| p.base_branch.clone());
        self.picker.update(cx, |picker, cx| picker.set_project(project_id, default_worktree, window, cx));
        // The picker names a worktree's branch itself.
        let branch = base_branch.filter(|_| !self.picker.read(cx).shows_branch());
        // Worktrees need a project; the choice only shows when one is picked.
        let picker = project_id.map(|_| AnyView::from(self.picker.clone()));
        self.composer.update(cx, |c, cx| {
            c.set_context(context, branch, cx);
            c.set_workspace_picker(picker, cx);
            c.set_project(project_id, cx);
        });
    }

    /// Sets the next send up as a two-agent race (the checklist's "Try a
    /// race") and puts the cursor in the composer.
    pub fn arm_race(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(race) = self.composer.read(cx).race().cloned() {
            race.update(cx, |race, cx| race.set_count(2, cx));
        }
        Composer::focus(&self.composer.clone(), window, cx);
    }

    pub fn composer(&self) -> &Entity<crate::composer::Composer> {
        &self.composer
    }

    pub fn focus_composer(home: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let composer = home.read(cx).composer.clone();
        Composer::focus(&composer, window, cx);
    }

    /// The picked project, else the one used most recently, else the first.
    pub(crate) fn project(&self, cx: &App) -> Option<ProjectId> {
        if let Some(picked) = self.picked {
            return picked;
        }
        let state = self.app.read(cx).state();
        state
            .threads
            .values()
            .filter(|t| t.project.is_some())
            .max_by_key(|t| t.updated_ms)
            .and_then(|t| t.project)
            .or_else(|| state.projects.first().map(|p| p.id))
    }

    /// Starts a thread with the message. `background` (Ctrl+Enter on the
    /// draft) stays here with a fresh draft, the same agent and workspace
    /// choices, and says where the thread went.
    fn start(&mut self, text: String, attachments: Vec<Attachment>, background: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            // The previous one is still being created: keep this message.
            Composer::restore(&self.composer.clone(), &text, attachments, window, cx);
            return;
        }
        let project = self.project(cx);
        let config = self.composer.read(cx).config().clone();
        let app = self.app.clone();
        // A race runs the prompt in several worktrees and opens the compare
        // view instead of one thread.
        if let Some(race) = self.composer.read(cx).race().cloned()
            && race.read(cx).is_racing()
        {
            use gpui_kit::component::notification::Notification;
            let Some(project) = project else {
                Composer::restore(&self.composer.clone(), &text, attachments, window, cx);
                window.push_notification(Notification::warning("Pick a project to race in."), cx);
                return;
            };
            if !attachments.is_empty() {
                Composer::restore(&self.composer.clone(), &text, attachments, window, cx);
                window.push_notification(Notification::warning("Races don’t take attachments yet."), cx);
                return;
            }
            if let Some(request) = race.update(cx, |race, cx| race.take(&config, cx)) {
                crate::teams::start_race(&app, self.workspace.clone(), project, text, request, window, cx);
            }
            return;
        }
        self.sending = true;
        // The thread and its first message in one step: a message that
        // can't be sent leaves no empty thread behind.
        let place = self.picker.read(cx).thread_place();
        let begin = ThreadBegin { project, config, place, text: text.clone(), attachments: attachments.clone() };
        let create = app.update(cx, |app, cx| app.call(Command::BeginThread(Box::new(begin)), cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = create.await;
            let thread = match result {
                Ok(Reply::Thread(id)) => id,
                Ok(_) => return,
                Err(message) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.sending = false;
                        // Put the whole message back, attachments too.
                        Composer::restore(&this.composer.clone(), &text, attachments, window, cx);
                        // The project's checked-in worktree command waits for
                        // approval: show it, then Send again.
                        if message.contains(LAYOUT_NOT_APPROVED)
                            && let Some(project) = this.project(cx)
                        {
                            crate::project::worktree_prefs::approve_dialog(this.app.clone(), project, window, cx);
                            return;
                        }
                        window.push_notification(
                            crate::notify::error(message).title("Couldn’t start the thread"),
                            cx,
                        );
                    });
                    return;
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.sending = false;
                // A previous worktree was for this thread; the next follows
                // the defaults again.
                if matches!(this.picker.read(cx).place(), Place::Existing { .. }) {
                    this.picker.update(cx, |picker, cx| picker.reset(cx));
                    this.sync_context(window, cx);
                }
                // BeginThread sent the message with the thread.
                if background {
                    let title = text.lines().next().unwrap_or_default().chars().take(60).collect::<String>();
                    crate::composer::started_in_background(thread, title, this.workspace.clone(), window, cx);
                } else {
                    let _ = this.workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(thread), window, cx));
                }
            });
        })
        .detach();
    }
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let project_id = self.project(cx);
        let project_name = project_id
            .and_then(|id| state.projects.iter().find(|p| p.id == id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "No project".into());
        let mut projects: Vec<(ProjectId, String)> = state.active_projects().map(|p| (p.id, p.name.clone())).collect();
        // Pinned projects first.
        let prefs = crate::prefs::get(cx);
        projects.sort_by_key(|(id, _)| prefs.pin_rank(id.0));
        let mut recent: Vec<&Thread> = state.threads.values().filter(|t| !t.archived && !t.side).collect();
        recent.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        let recent: Vec<Thread> = recent.into_iter().take(5).cloned().collect();
        let this = cx.weak_entity();
        let now = now_ms();
        let app = self.app.clone();
        let picker = Button::new("home-project")
            .ghost()
            .small()
            .icon(Icon::new(gpui_kit::component::IconName::Folder))
            .label(project_name)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &projects {
                    let (this, id) = (this.clone(), *id);
                    menu = menu.item(PopupMenuItem::new(name.clone()).checked(project_id == Some(id)).on_click(
                        move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| this.select_project(Some(id), window, cx));
                        },
                    ));
                }
                let none = this.clone();
                menu.item(PopupMenuItem::new("No project (scratch folder)").checked(project_id.is_none()).on_click(
                    move |_, window, cx| {
                        let _ = none.update(cx, |this, cx| this.select_project(None, window, cx));
                    },
                ))
                .separator()
                .item(PopupMenuItem::new("Add project…").icon(Lucide::FolderPlus).on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(AddProject), cx)
                }))
                .item(PopupMenuItem::new("New project…").icon(Lucide::FolderGit2).on_click({
                    let app = app.clone();
                    move |_, window, cx| crate::project::new_project::open(app.clone(), window, cx)
                }))
            });
        // Where the thread runs: shown once there is more than one host.
        let hosts = self.app.read(cx).hosts().hosts.clone();
        let active_host = self.app.read(cx).active_entry().clone();
        let run_on = (hosts.len() > 1).then(|| {
            let app = self.app.clone();
            Button::new("home-run-on")
                .ghost()
                .small()
                .icon(Icon::new(crate::hosts::kind_icon(&active_host)))
                .label(active_host.label())
                .dropdown_caret(true)
                .tooltip("Run on: the computer this thread’s agent works on")
                .dropdown_menu(move |mut menu, _, cx| {
                    let active = app.read(cx).active_entry().id.clone();
                    let balance_app = app.clone();
                    menu = menu
                        .item(PopupMenuItem::new("Least busy computer").icon(Lucide::Gauge).on_click(move |_, window, cx| {
                            balance(&balance_app, window, cx);
                        }))
                        .separator();
                    for entry in &hosts {
                        let summary = app.read(cx).summary(&entry.id);
                        let (_, status) = crate::hosts::status_line(entry, &summary);
                        let id = SharedString::from(entry.id.clone());
                        let label = if entry.id == active { entry.label() } else { format!("{} · {status}", entry.label()) };
                        menu = menu.item(
                            PopupMenuItem::new(label)
                                .icon(crate::hosts::kind_icon(entry))
                                .checked(entry.id == active)
                                .on_click(move |_, window, cx| {
                                    crate::hosts::switch_to(id.clone(), window, cx)
                                }),
                        );
                    }
                    menu.separator().item(PopupMenuItem::new("Add host…").icon(gpui_kit::component::IconName::Plus).on_click(
                        |_, window, cx| crate::hosts::add::open(window, cx),
                    ))
                })
        });
        // Keys worth knowing from here; a hint without a key is only a label
        // that looks clickable, so it is left out.
        let shortcut = |label: &'static str, action: &dyn Action| {
            Kbd::binding_for_action(action, None, window).map(|kbd| {
                h_flex().gap_1p5().text_xs().text_color(theme.muted_foreground).child(kbd).child(label)
            })
        };
        let hints: Vec<_> = [shortcut("Search and commands", &OpenPalette), shortcut("Inbox", &GoInbox), shortcut("Add project", &AddProject)]
            .into_iter()
            .flatten()
            .collect();
        // Recent threads as rows on one spine: the title leads, its status
        // glyph keeps a fixed lane after it, then the project and the age.
        let recent_rows: Vec<AnyElement> = recent
            .iter()
            .map(|thread| {
                let id = thread.id;
                let project = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.name.clone());
                let open = {
                    let workspace = self.workspace.clone();
                    move |window: &mut Window, cx: &mut App| {
                        let _ = workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(id), window, cx));
                    }
                };
                let focus = crate::ui::row_focus(("recent-focus", id.0), window, cx);
                crate::ui::focusable_row(h_flex().id(("recent", id.0)), &focus, open, &theme)
                    .h_9()
                    .px_2()
                    .gap_3()
                    .rounded(theme.radius)
                    .text_sm()
                    .cursor_default()
                    .hover(|s| s.bg(theme.secondary_hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let _ = this.workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(id), window, cx));
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(display_title(thread).to_owned()))
                    // The sidebar row's glyph: a failure already seen is no longer news.
                    .child(StatusGlyph::new(("recent-glyph", id.0), thread, state))
                    .child(
                        div()
                            .flex_none()
                            .max_w(rems(10.))
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .children(project),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w_8()
                            .text_right()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format::relative_time(thread.updated_ms, now)),
                    )
                    .into_any_element()
            })
            .collect();
        v_flex()
            .size_full()
            .id("home")
            // The controls under the composer, by key (bound in its draft).
            .on_action(cx.listener(|this, _: &CycleWorkspacePlace, window, cx| {
                this.picker.update(cx, |picker, cx| picker.cycle_place(window, cx));
            }))
            .on_action(cx.listener(|this, _: &UsePreviousWorktree, window, cx| {
                if !this.picker.update(cx, |picker, cx| picker.use_previous(window, cx)) {
                    window.push_notification(gpui_kit::component::notification::Notification::info("No previous worktree in this project yet."), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PickBaseBranch, window, cx| {
                this.picker.update(cx, |picker, cx| picker.pick_branch(window, cx));
            }))
            .on_action(cx.listener(|this, _: &CycleHost, window, cx| {
                let ids: Vec<String> = this.app.read(cx).hosts().hosts.iter().map(|h| h.id.clone()).collect();
                let active = this.app.read(cx).active_entry().id.clone();
                match crate::project::picker::next_host(&ids, &active) {
                    Some(next) => crate::hosts::switch_to(next.clone().into(), window, cx),
                    None => window.push_notification(gpui_kit::component::notification::Notification::info("Only one host: add another under Hosts."), cx),
                }
            }))
            .overflow_y_scroll()
            .items_center()
            // The padding sits outside the column, so Home's composer is as
            // wide as the thread's it becomes.
            .px_4()
            .child(
                v_flex()
                    .w_full()
                    .max_w(crate::composer::column_max(cx))
                    .pt(relative(0.16))
                    .pb_8()
                    .gap_4()
                    .child(
                        v_flex()
                            .items_center()
                            .gap_2()
                            // The mark on a tinted tile: the one bit of color on the page.
                            .child(
                                h_flex()
                                    .size_12()
                                    .mb_1()
                                    .justify_center()
                                    .rounded(theme.radius_lg)
                                    .bg(theme.primary.opacity(0.12))
                                    .child(Icon::new(Lucide::Orbit).large().text_color(theme.primary)),
                            )
                            .child(div().text_3xl().font_weight(FontWeight::SEMIBOLD).child("What should we build?"))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("Working in")
                                    .child(picker)
                                    .when_some(run_on, |el, run_on| el.child("on").child(run_on)),
                            ),
                    )
                    .child(self.composer.clone())
                    .when(!hints.is_empty(), |el| el.child(h_flex().justify_center().gap_4().children(hints)))
                    .children(crate::onboarding::checklist::render(cx))
                    .when(!recent_rows.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .mt_6()
                                .gap_1()
                                // The label on the rows' text edge (the list's
                                // inset plus the row's).
                                .child(crate::ui::section_label("Recent", cx).px_3().pt_0())
                                .child(v_flex().p_1().gap_0p5().rounded(theme.radius_lg).bg(theme.group_box).children(recent_rows)),
                        )
                    }),
            )
    }
}

/// Shows the computer load balancing picks (the least busy connected one,
/// by the weights in Settings › Hosts), so the next thread starts there.
fn balance(app: &Entity<crate::app_state::AppState>, window: &mut Window, cx: &mut App) {
    let pick = app.update(cx, |app, cx| app.least_busy(cx));
    let shown = app.read(cx).active_entry().id.clone();
    window
        .spawn(cx, async move |cx| {
            let chosen = pick.await;
            let _ = cx.update(|window, cx| match chosen {
                Some(id) if id != shown => crate::hosts::switch_to(id.into(), window, cx),
                Some(_) => window.push_notification(
                    gpui_kit::component::notification::Notification::info("This computer is the least busy one.").autohide(true),
                    cx,
                ),
                None => window.push_notification(
                    gpui_kit::component::notification::Notification::warning(
                        "No connected computer can take a thread now: they’re busy, out of memory, set to Manual only, or didn’t answer.",
                    ),
                    cx,
                ),
            });
        })
        .detach();
}
