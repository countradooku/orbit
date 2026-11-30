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
use crate::ui::{Attention, StatusGlyph};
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
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub fn new(app: Entity<AppState>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let defaults = new_thread_config(&app, cx);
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
                ComposerEvent::Stop => {}
            }),
            cx.observe_in(&app, window, |this, app, window, cx| {
                // Adopt the last used settings until the user changes them here.
                if !this.config_touched {
                    let project = this.project(cx);
                    let defaults = project_config(&app, project, cx);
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
            _subscriptions: subs,
        };
        home.sync_context(window, cx);
        home
    }

    pub fn select_project(&mut self, project: Option<ProjectId>, window: &mut Window, cx: &mut Context<Self>) {
        self.picked = Some(project);
        // A project's own agent, unless the user picked one here.
        if !self.config_touched {
            let config = project_config(&self.app, project, cx);
            self.composer.update(cx, |c, cx| c.set_config(config, cx));
        }
        self.sync_context(window, cx);
        cx.notify();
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
        let own = project.and_then(|p| self.app.read(cx).state().project_configs.get(&p).and_then(|c| c.worktree_by_default));
        let default_worktree = own.unwrap_or(crate::settings::get(cx).workspace.worktree_by_default);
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
        let command = match project {
            Some(project) => Command::CreateThreadAt { project, config, place: self.picker.read(cx).thread_place() },
            None => Command::CreateThread { project: None, config, worktree: false },
        };
        let create = app.update(cx, |app, cx| app.call(command, cx));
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
                        window.push_notification(
                            gpui_kit::component::notification::Notification::error(message).title("Couldn’t start the thread"),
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
                let title = text.lines().next().unwrap_or_default().chars().take(60).collect::<String>();
                this.app.update(cx, |app, cx| {
                    app.run(Command::Send { thread, text, attachments, steer: false }, window, cx)
                });
                if background {
                    crate::composer::started_in_background(thread, title, this.workspace.clone(), window, cx);
                } else {
                    let _ = this.workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(thread), window, cx));
                }
            });
        })
        .detach();
    }
}

/// The project's own agent for new threads (Settings › Projects), else the
/// last used.
fn project_config(app: &Entity<AppState>, project: Option<ProjectId>, cx: &App) -> ThreadConfig {
    let own = project.and_then(|p| app.read(cx).state().project_configs.get(&p).and_then(|c| c.default_config.clone()));
    match own {
        Some(mut config) => {
            config.access = config.access.for_new_thread();
            config
        }
        None => new_thread_config(app, cx),
    }
}

/// The last used model and options, with the access level from settings: a
/// new thread starts at the chosen default, never at full access.
fn new_thread_config(app: &Entity<AppState>, cx: &App) -> ThreadConfig {
    let mut config = app.read(cx).state().defaults.clone();
    config.access = crate::settings::get(cx).agents.default_access.for_new_thread();
    config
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
        let projects: Vec<(ProjectId, String)> = state.active_projects().map(|p| (p.id, p.name.clone())).collect();
        let mut recent: Vec<&Thread> = state.threads.values().filter(|t| !t.archived).collect();
        recent.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        let recent: Vec<Thread> = recent.into_iter().take(5).cloned().collect();
        let this = cx.weak_entity();
        let now = now_ms();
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
        let shortcut = |label: &'static str, action: &dyn Action| {
            h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .children(Kbd::binding_for_action(action, None, window))
                .child(label)
        };
        v_flex()
            .size_full()
            .id("home")
            .overflow_y_scroll()
            .items_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(crate::settings::chat_column(cx))
                    .px_4()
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
                                    .border_1()
                                    .border_color(theme.primary.opacity(0.3))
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
                    .child(
                        h_flex()
                            .justify_center()
                            .gap_4()
                            .child(shortcut("Search and commands", &OpenPalette))
                            .child(shortcut("Inbox", &GoInbox))
                            .child(shortcut("Add project", &AddProject)),
                    )
                    .children(crate::onboarding::checklist::render(cx))
                    .when(!recent.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .mt_6()
                                .gap_1()
                                .child(crate::ui::section_label("Recent", cx).px_1())
                                .child(
                                v_flex()
                                .p_1()
                                .gap_0p5()
                                .rounded(theme.radius_lg)
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.group_box)
                                .children(recent.iter().map(|thread| {
                                    let id = thread.id;
                                    let project = thread
                                        .project
                                        .and_then(|p| state.projects.iter().find(|x| x.id == p))
                                        .map(|p| p.name.clone());
                                    h_flex()
                                        .id(("recent", id.0))
                                        .h_9()
                                        .px_2p5()
                                        .gap_2p5()
                                        .rounded(theme.radius)
                                        .text_sm()
                                        .cursor_default()
                                        .hover(|s| s.bg(theme.secondary_hover))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let _ = this.workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(id), window, cx));
                                        }))
                                        .child(StatusGlyph::attention(("recent-glyph", id.0), Attention::of(thread)))
                                        .child(div().flex_1().min_w_0().truncate().child(display_title(thread).to_owned()))
                                        .when_some(project, |el, p| {
                                            el.child(div().text_xs().text_color(theme.muted_foreground).child(p))
                                        })
                                        .child(
                                            div()
                                                .w_8()
                                                .text_right()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format::relative_time(thread.updated_ms, now)),
                                        )
                                })),
                                ),
                        )
                    }),
            )
    }
}
