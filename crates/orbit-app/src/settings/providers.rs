//! Settings › Agents' way into the engine's provider extras
//! (`ProvidersCommand`), until the Providers page is rebuilt: each agent's
//! update ("Update now" runs its updater in a terminal shown in a dialog)
//! and the ACP registry (browse it, add an agent).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;
use orbit_terminal::{TerminalEvent, TerminalView};

use crate::app_state::{AppEvent, AppState};
use crate::assets::Lucide;

/// The engine's answer to the first check, kept until an event replaces it.
#[derive(Default)]
struct Loaded {
    state: Option<ProvidersState>,
    asked: bool,
}

impl Global for Loaded {}

/// Asks the engine once per run for the update state (it reads the latest
/// versions when its last check is old).
pub(super) fn ensure_loaded(app: &Entity<AppState>, cx: &mut App) {
    if cx.try_global::<Loaded>().is_some_and(|l| l.asked) {
        return;
    }
    cx.default_global::<Loaded>().asked = true;
    let task = app.update(cx, |app, cx| app.call(Command::Providers(ProvidersCommand::CheckUpdates { force: false }), cx));
    cx.spawn(async move |cx| {
        if let Ok(Reply::Providers(ProvidersReply::State(state))) = task.await {
            cx.update(|cx| {
                cx.default_global::<Loaded>().state = Some(*state);
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// The latest state: broadcast, else the first answer.
pub(super) fn state(app: &Entity<AppState>, cx: &App) -> Option<ProvidersState> {
    app.read(cx).state().provider_extras.clone().or_else(|| cx.try_global::<Loaded>().and_then(|l| l.state.clone()))
}

/// "Update to x.y.z" (or "Show update" while one runs) for `instance`.
pub(super) fn update_button(app: &Entity<AppState>, instance: &str, name: &str, cx: &App) -> Option<AnyElement> {
    let update = state(app, cx)?.update(instance).cloned()?;
    let id = SharedString::from(format!("update-agent-{instance}"));
    let (app, instance, name) = (app.clone(), instance.to_owned(), name.to_owned());
    if let Some(term) = update.running {
        let command = update.command.clone().unwrap_or_default();
        return Some(
            Button::new(id)
                .outline()
                .small()
                .icon(Icon::new(Lucide::ScrollText))
                .label("Show update")
                .on_click(move |_, window, cx| open_update(app.clone(), term, command.clone(), &name, window, cx))
                .into_any_element(),
        );
    }
    let latest = update.latest.clone().filter(|_| update.available())?;
    let tooltip = match &update.command {
        Some(command) => format!("Runs {command} in a terminal"),
        None => "Moves the agent to the registry’s newest version".to_owned(),
    };
    Some(
        Button::new(id)
            .outline()
            .small()
            .icon(Icon::new(Lucide::Download))
            .label(format!("Update to {latest}"))
            .tooltip(tooltip)
            .on_click(move |_, window, cx| start_update(app.clone(), instance.clone(), name.clone(), window, cx))
            .into_any_element(),
    )
}

fn start_update(app: Entity<AppState>, instance: String, name: String, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Providers(ProvidersCommand::Update { instance }), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = handle.update(cx, |_, window, cx| match result {
            Ok(Reply::Providers(ProvidersReply::Updating { term, command })) => open_update(app, term, command, &name, window, cx),
            Ok(Reply::Providers(ProvidersReply::Repinned { version })) => window.push_notification(
                gpui_kit::component::notification::Notification::success(format!(
                    "{name} now runs {version}. New threads use it; running ones after a restart."
                )),
                cx,
            ),
            Ok(_) => {}
            Err(message) => window.push_notification(crate::notify::error(message), cx),
        });
    })
    .detach();
}

fn open_update(app: Entity<AppState>, term: TermId, command: String, name: &str, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| UpdateView::new(app, term, command, window, cx));
    let focus = view.read(cx).terminal.focus_handle(cx);
    let title = format!("Updating {name}");
    crate::ui::open_dialog(window, cx, move |dialog, _, _| dialog.title(title.clone()).w(px(720.)).child(view.clone()));
    window.focus(&focus, cx);
}

/// The updater's terminal: its output live, keystrokes back to it (an
/// updater may ask for a password), and how it ended.
struct UpdateView {
    app: Entity<AppState>,
    term: TermId,
    command: String,
    terminal: Entity<TerminalView>,
    /// `Some` once it ended, with its exit code.
    ended: Option<Option<i32>>,
    /// Output that arrived while what came before was being read.
    buffered: Option<Vec<u8>>,
    _subscriptions: Vec<Subscription>,
}

impl UpdateView {
    fn new(app: Entity<AppState>, term: TermId, command: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let terminal = cx.new(|cx| TerminalView::new(window, cx));
        let subscriptions = vec![
            cx.subscribe(&terminal, |this, _, event: &TerminalEvent, cx| {
                let term = this.term;
                match event {
                    // The engine answers cursor queries for command terminals.
                    TerminalEvent::Input(data) if this.ended.is_none() && !crate::project::runs::is_cursor_report(data) => {
                        this.app.read(cx).send(Command::TerminalInput { term, data: data.clone() });
                    }
                    TerminalEvent::Resize { cols, rows } if this.ended.is_none() => {
                        this.app.read(cx).send(Command::ResizeTerminal { term, cols: *cols, rows: *rows });
                    }
                    _ => {}
                }
            }),
            cx.subscribe(&app, |this, _, event: &AppEvent, cx| match event {
                AppEvent::TerminalOutput { term, data } if *term == this.term => match &mut this.buffered {
                    Some(buffer) => buffer.extend_from_slice(data),
                    None => this.terminal.update(cx, |view, cx| view.feed(data, cx)),
                },
                AppEvent::TerminalExited { term, code } if *term == this.term => {
                    this.ended = Some(*code);
                    cx.notify();
                }
                _ => {}
            }),
        ];
        // What it printed before this view existed.
        let tail = app.update(cx, |app, cx| app.call(Command::ReadTerminal { term, max_bytes: 0 }, cx));
        cx.spawn(async move |this, cx| {
            let result = tail.await;
            let _ = this.update(cx, |this, cx| {
                let buffered = this.buffered.take().unwrap_or_default();
                let data = match result {
                    Ok(Reply::TerminalTail { data, info, .. }) => {
                        if !info.running && this.ended.is_none() {
                            this.ended = Some(info.exit_code);
                        }
                        data
                    }
                    _ => buffered,
                };
                this.terminal.update(cx, |view, cx| view.feed(&data, cx));
                cx.notify();
            });
        })
        .detach();
        Self { app, term, command, terminal, ended: None, buffered: Some(Vec::new()), _subscriptions: subscriptions }
    }
}

impl Render for UpdateView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (status, color) = match self.ended {
            None => ("Updating. Answer in the terminal if the updater asks for anything.".to_owned(), theme.muted_foreground),
            Some(Some(0)) => ("Done. Orbit checks the agent’s version again.".to_owned(), theme.success),
            Some(Some(code)) => (format!("The updater failed (exit code {code}). Its output is above."), theme.danger),
            Some(None) => ("The updater stopped.".to_owned(), theme.muted_foreground),
        };
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(format!("$ {}", self.command)),
            )
            .child(
                div()
                    .h(px(320.))
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .child(self.terminal.clone()),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .text_sm()
                    .text_color(color)
                    .when(self.ended.is_none(), |row| row.child(Spinner::new().small()))
                    .child(status),
            )
    }
}

// ── The ACP registry ─────────────────────────────────────────────────────

/// Opens the registry: agents to add as instances.
pub(super) fn open_registry(app: Entity<AppState>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| {
        let mut view = RegistryView { app, registry: None, loading: false, error: None, adding: None, _task: None };
        view.load(false, cx);
        view
    });
    crate::ui::open_dialog(window, cx, move |dialog, _, _| dialog.title("ACP registry").w(px(640.)).child(view.clone()));
}

struct RegistryView {
    app: Entity<AppState>,
    registry: Option<AcpRegistry>,
    loading: bool,
    error: Option<String>,
    /// The agent being added.
    adding: Option<String>,
    _task: Option<Task<()>>,
}

impl RegistryView {
    fn load(&mut self, refresh: bool, cx: &mut Context<Self>) {
        self.loading = true;
        cx.notify();
        let reply = self.app.update(cx, |app, cx| app.call(Command::Providers(ProvidersCommand::Registry { refresh }), cx));
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(Reply::Providers(ProvidersReply::Registry(registry))) => {
                        this.registry = Some(*registry);
                        this.error = None;
                    }
                    Ok(_) => this.error = Some("This host can’t read the ACP registry; update its orbitd.".into()),
                    Err(message) => this.error = Some(message),
                }
                cx.notify();
            });
        }));
    }

    fn add(&mut self, agent: &RegistryAgent, window: &mut Window, cx: &mut Context<Self>) {
        self.adding = Some(agent.id.clone());
        cx.notify();
        let name = agent.name.clone();
        let reply = self.app.update(cx, |app, cx| app.call(Command::Providers(ProvidersCommand::AddFromRegistry { agent: agent.id.clone() }), cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.adding = None;
                match result {
                    Ok(_) => {
                        window.push_notification(
                            gpui_kit::component::notification::Notification::success(format!(
                                "Added {name}. It joins the model picker once Orbit finds it running."
                            )),
                            cx,
                        );
                        this.load(false, cx);
                    }
                    Err(message) => window.push_notification(crate::notify::error(message), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn row(&self, agent: &RegistryAgent, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let action = match (&agent.added, &agent.launch) {
            (Some(_), _) => h_flex()
                .gap_1()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::Check).small())
                .child("Added")
                .into_any_element(),
            (None, Some(launch)) => {
                let agent_for_click = agent.clone();
                Button::new(SharedString::from(format!("registry-add-{}", agent.id)))
                    .outline()
                    .small()
                    .label("Add")
                    .tooltip(format!("Runs it with {}", launch.binary))
                    .loading(self.adding.as_deref() == Some(agent.id.as_str()))
                    .disabled(self.adding.is_some())
                    .on_click(cx.listener(move |this, _, window, cx| this.add(&agent_for_click, window, cx)))
                    .into_any_element()
            }
            (None, None) => div().into_any_element(),
        };
        h_flex()
            .id(SharedString::from(format!("registry-{}", agent.id)))
            .gap_3()
            .px_3()
            .py_2()
            .items_start()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(agent.name.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(agent.version.clone())),
                    )
                    .when(!agent.description.is_empty(), |col| {
                        col.child(div().text_xs().text_color(theme.muted_foreground).child(agent.description.clone()))
                    })
                    .when_some(agent.unavailable.clone().filter(|_| agent.added.is_none()), |col, why| {
                        col.child(div().text_xs().text_color(theme.muted_foreground).italic().child(why))
                    }),
            )
            .child(div().flex_none().child(action))
    }
}

impl Render for RegistryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let agents = self.registry.as_ref().map(|r| r.agents.clone()).unwrap_or_default();
        let problem = self.registry.as_ref().and_then(|r| r.problem.clone());
        let body = if self.registry.is_none() && self.loading {
            h_flex().h(px(360.)).justify_center().child(Spinner::new()).into_any_element()
        } else if let (None, Some(error)) = (&self.registry, &self.error) {
            v_flex()
                .h(px(360.))
                .justify_center()
                .items_center()
                .gap_3()
                .child(div().text_sm().text_color(theme.muted_foreground).child(error.clone()))
                .child(Button::new("registry-retry").outline().small().label("Try again").on_click(cx.listener(|this, _, _, cx| this.load(true, cx))))
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = agents.iter().map(|a| self.row(a, cx).into_any_element()).collect();
            v_flex()
                .id("registry-agents")
                .h(px(360.))
                .overflow_y_scroll()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .children(rows)
                .into_any_element()
        };
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Orbit runs these agents with npx or uvx, pinned to the version listed, or runs their program when it is installed."),
                    )
                    .child(
                        Button::new("registry-refresh")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .tooltip("Read the registry again")
                            .loading(self.loading && self.registry.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.load(true, cx))),
                    ),
            )
            .when_some(problem, |col, problem| col.child(div().text_xs().text_color(theme.warning).child(problem)))
            .child(body)
    }
}
