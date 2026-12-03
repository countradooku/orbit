//! Settings › Agents' way into the engine's provider extras
//! (`ProvidersCommand`): each agent's update ("Update now" runs its updater
//! in a terminal shown in a dialog), custom models and secret variables,
//! and the ACP registry (browse it, add an agent).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use super::kit::RenderOptions;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;
use orbit_terminal::{TerminalEvent, TerminalView};

use crate::app_state::{AppEvent, AppState};
use crate::assets::Lucide;

/// Settings asked this run for a check of agent updates.
struct Asked;

impl Global for Asked {}

/// When Settings opens: the extras when the connection didn't bring them
/// (a host that answered late), and the update checks that are due, once
/// per run (the engine checks again every few hours by itself).
pub(super) fn ensure_loaded(app: &Entity<AppState>, cx: &mut App) {
    if cx.has_global::<Asked>() {
        return;
    }
    cx.set_global(Asked);
    app.update(cx, |app, cx| {
        if app.state().provider_extras.is_none() {
            app.fetch_provider_extras(cx);
        }
        app.send(Command::Providers(ProvidersCommand::CheckUpdates { force: false }));
    });
}

/// What the engine keeps about provider instances besides the settings.
pub(super) fn state(app: &Entity<AppState>, cx: &App) -> Option<ProvidersState> {
    app.read(cx).state().provider_extras.clone()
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
    if update.queued {
        return Some(
            Button::new(id)
                .outline()
                .small()
                .icon(Icon::new(Lucide::Clock))
                .label("Waiting to update")
                .tooltip("Its updater starts when the one running now ends")
                .disabled(true)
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

/// "Update all": updates every agent with a newer version, opens the first
/// updater's terminal and says what happened to the rest.
pub(super) fn update_all(app: Entity<AppState>, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Providers(ProvidersCommand::UpdateAll), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = handle.update(cx, |_, window, cx| match result {
            Ok(Reply::Providers(ProvidersReply::UpdatingAll(started))) => {
                let name_of = |id: &str, cx: &App| {
                    app.read(cx).state().providers.iter().find(|p| p.instance_id() == id).map_or(id.to_owned(), |p| p.display_name().to_owned())
                };
                let summary = update_all_summary(&started, |id| name_of(id, cx));
                let first = started.iter().find_map(|s| match &s.outcome {
                    UpdateOutcome::Running { term, command } => Some((*term, command.clone(), name_of(&s.instance, cx))),
                    _ => None,
                });
                if let Some((term, command, name)) = first {
                    open_update(app.clone(), term, command, &name, window, cx);
                }
                window.push_notification(gpui_kit::component::notification::Notification::info(summary), cx);
            }
            Ok(_) => {}
            Err(message) => window.push_notification(crate::notify::error(message), cx),
        });
    })
    .detach();
}

/// What "Update all" did, in a sentence or two: who updates now, who
/// waits, who moved to a new version, who couldn't.
pub(super) fn update_all_summary(started: &[UpdateStarted], name: impl Fn(&str) -> String) -> String {
    let mut running = Vec::new();
    let mut queued = Vec::new();
    let mut lines = Vec::new();
    for s in started {
        match &s.outcome {
            UpdateOutcome::Running { .. } => running.push(name(&s.instance)),
            UpdateOutcome::Queued => queued.push(name(&s.instance)),
            UpdateOutcome::Repinned { version } => lines.push(format!("{} now runs {version}.", name(&s.instance))),
            UpdateOutcome::Failed { message } => lines.push(format!("{}: {message}", name(&s.instance))),
        }
    }
    let mut out = Vec::new();
    if !running.is_empty() {
        out.push(format!("Updating {}.", running.join(", ")));
    }
    if !queued.is_empty() {
        out.push(format!("Then {}, one at a time.", queued.join(", ")));
    }
    out.extend(lines);
    out.join(" ")
}

/// "Sign in" for an ACP agent: runs the agent's own terminal sign-in in a
/// terminal shown in a dialog (the engine refuses agents without one).
pub(super) fn sign_in_button(app: &Entity<AppState>, instance: &str, name: &str) -> AnyElement {
    let id = SharedString::from(format!("sign-in-agent-{instance}"));
    let (app, instance, name) = (app.clone(), instance.to_owned(), name.to_owned());
    Button::new(id)
        .ghost()
        .small()
        .icon(Icon::new(Lucide::LogIn))
        .tooltip(format!("Runs {name}’s own sign-in in a terminal"))
        .on_click(move |_, window, cx| {
            let task = app.update(cx, |app, cx| app.call(Command::Providers(ProvidersCommand::SignIn { instance: instance.clone() }), cx));
            let (app, name, handle) = (app.clone(), name.clone(), window.window_handle());
            cx.spawn(async move |cx| {
                let result = task.await;
                let _ = handle.update(cx, |_, window, cx| match result {
                    Ok(Reply::Providers(ProvidersReply::SigningIn { term, command })) => {
                        open_terminal(app, Job::SignIn, term, command, &name, window, cx)
                    }
                    Ok(_) => {}
                    Err(message) => window.push_notification(crate::notify::error(message), cx),
                });
            })
            .detach();
        })
        .into_any_element()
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
    open_terminal(app, Job::Update, term, command, name, window, cx);
}

/// The agent's own sign-in (`ProvidersCommand::AddAccount`) running in
/// `term`, in a dialog like an update's.
pub(crate) fn open_sign_in(app: Entity<AppState>, term: TermId, command: String, name: &str, window: &mut Window, cx: &mut App) {
    open_terminal(app, Job::AddAccount, term, command, name, window, cx);
}

/// What a terminal dialog runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Update,
    SignIn,
    /// Signs a Claude Code or Codex folder in to another account.
    AddAccount,
}

fn open_terminal(app: Entity<AppState>, job: Job, term: TermId, command: String, name: &str, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| UpdateView::new(app, job, term, command, window, cx));
    let focus = view.read(cx).terminal.focus_handle(cx);
    let title = match job {
        Job::Update => format!("Updating {name}"),
        Job::SignIn => format!("Signing in to {name}"),
        Job::AddAccount => format!("Sign {name} in to another account"),
    };
    crate::ui::open_dialog(window, cx, move |dialog, _, _| dialog.title(title.clone()).w(px(720.)).child(view.clone()));
    window.focus(&focus, cx);
}

/// The updater's terminal: its output live, keystrokes back to it (an
/// updater may ask for a password), and how it ended.
struct UpdateView {
    app: Entity<AppState>,
    job: Job,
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
    fn new(app: Entity<AppState>, job: Job, term: TermId, command: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
        Self { app, job, term, command, terminal, ended: None, buffered: Some(Vec::new()), _subscriptions: subscriptions }
    }
}

impl Render for UpdateView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (status, color) = match (self.job, self.ended) {
            (Job::Update, None) => ("Updating. Answer in the terminal if the updater asks for anything.".to_owned(), theme.muted_foreground),
            (Job::Update, Some(Some(0))) => ("Done. Orbit checks the agent’s version again.".to_owned(), theme.success),
            (Job::Update, Some(Some(code))) => (format!("The updater failed (exit code {code}). Its output is above."), theme.danger),
            (Job::Update, Some(None)) => ("The updater stopped.".to_owned(), theme.muted_foreground),
            (Job::SignIn, None) => ("Follow the agent’s sign-in in the terminal.".to_owned(), theme.muted_foreground),
            (Job::SignIn, Some(Some(0))) => ("Signed in. Orbit checks the agent again.".to_owned(), theme.success),
            (Job::SignIn, Some(Some(code))) => {
                (format!("The sign-in failed (exit code {code}). Its output is above and on the agent’s card."), theme.danger)
            }
            (Job::SignIn | Job::AddAccount, Some(None)) => ("The sign-in stopped.".to_owned(), theme.muted_foreground),
            (Job::AddAccount, None) => {
                ("Signing in. Follow the agent in the terminal; it may open your browser.".to_owned(), theme.muted_foreground)
            }
            (Job::AddAccount, Some(Some(0))) => {
                ("Signed in. Both accounts are in the model picker’s Account list now.".to_owned(), theme.success)
            }
            (Job::AddAccount, Some(Some(code))) => {
                (format!("The sign-in failed (exit code {code}). Your previous account is saved."), theme.danger)
            }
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

/// Opens the registry: agents to add as instances, with a filter.
pub(super) fn open_registry(app: Entity<AppState>, window: &mut Window, cx: &mut App) {
    let query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter agents"));
    let focus = query.read(cx).focus_handle(cx);
    let view = cx.new(|cx| {
        let _query = cx.subscribe(&query, |_: &mut RegistryView, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut view = RegistryView { app, query, registry: None, loading: false, error: None, adding: None, _task: None, _query };
        view.load(false, cx);
        view
    });
    crate::ui::open_dialog(window, cx, move |dialog, _, _| dialog.title("Add from the ACP registry").w(px(672.)).child(view.clone()));
    window.focus(&focus, cx);
}

struct RegistryView {
    app: Entity<AppState>,
    query: Entity<InputState>,
    registry: Option<AcpRegistry>,
    loading: bool,
    error: Option<String>,
    /// The agent being added.
    adding: Option<String>,
    _task: Option<Task<()>>,
    _query: Subscription,
}

/// Whether `agent` matches every word of `query` (name, id, description,
/// authors), ignoring case.
fn registry_matches(agent: &RegistryAgent, query: &str) -> bool {
    let haystack = format!("{} {} {} {}", agent.name, agent.id, agent.description, agent.authors.join(" ")).to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| haystack.contains(word))
}

/// What a registry row says under the description: how Orbit would run it
/// and its license, or why it can't be added here.
fn registry_meta(agent: &RegistryAgent) -> String {
    if agent.added.is_none()
        && let Some(why) = &agent.unavailable
    {
        return why.clone();
    }
    let mut parts = Vec::new();
    if let Some(launch) = &agent.launch {
        parts.push(format!("Runs with {}", launch.binary));
    }
    if let Some(license) = &agent.license {
        parts.push(license.clone());
    }
    if !agent.authors.is_empty() {
        parts.push(format!("by {}", agent.authors.join(", ")));
    }
    parts.join(" · ")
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

    fn row(&self, agent: &RegistryAgent, first: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let action = match (&agent.added, &agent.launch) {
            (Some(_), _) => h_flex()
                .gap_1()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::Check).small())
                .child("Added")
                .into_any_element(),
            (None, Some(_)) => {
                let agent_for_click = agent.clone();
                Button::new(SharedString::from(format!("registry-add-{}", agent.id)))
                    .outline()
                    .small()
                    .label("Add")
                    .loading(self.adding.as_deref() == Some(agent.id.as_str()))
                    .disabled(self.adding.is_some())
                    .on_click(cx.listener(move |this, _, window, cx| this.add(&agent_for_click, window, cx)))
                    .into_any_element()
            }
            (None, None) => div().into_any_element(),
        };
        let meta = registry_meta(agent);
        let unavailable = agent.added.is_none() && agent.unavailable.is_some();
        h_flex()
            .id(SharedString::from(format!("registry-{}", agent.id)))
            .w_full()
            .gap_4()
            .px_4()
            .py_3()
            .items_start()
            .when(!first, |el| el.border_t_1().border_color(theme.border))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(agent.name.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(agent.version.clone()),
                            ),
                    )
                    .when(!agent.description.is_empty(), |col| {
                        col.child(div().text_xs().text_color(theme.muted_foreground).child(agent.description.clone()))
                    })
                    .when(!meta.is_empty(), |col| {
                        col.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .when(unavailable, |el| el.child(Icon::new(IconName::Info).xsmall()))
                                .child(meta),
                        )
                    }),
            )
            .child(div().flex_none().child(action))
    }
}

impl Render for RegistryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let query = self.query.read(cx).value().trim().to_owned();
        let agents: Vec<RegistryAgent> = self
            .registry
            .as_ref()
            .map(|r| r.agents.iter().filter(|a| registry_matches(a, &query)).cloned().collect())
            .unwrap_or_default();
        let problem = self.registry.as_ref().and_then(|r| r.problem.clone());
        let card = || v_flex().w_full().h(rems(24.)).rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.group_box);
        let body = if self.registry.is_none() && self.loading {
            card().justify_center().items_center().child(Spinner::new()).into_any_element()
        } else if let (None, Some(error)) = (&self.registry, &self.error) {
            card()
                .justify_center()
                .items_center()
                .gap_3()
                .px_8()
                .child(div().text_sm().text_center().text_color(theme.muted_foreground).child(error.clone()))
                .child(Button::new("registry-retry").outline().small().label("Try again").on_click(cx.listener(|this, _, _, cx| this.load(true, cx))))
                .into_any_element()
        } else if agents.is_empty() {
            card()
                .justify_center()
                .items_center()
                .child(div().text_sm().text_color(theme.muted_foreground).child(if query.is_empty() {
                    "The registry lists no agents.".to_owned()
                } else {
                    format!("No agents match “{query}”.")
                }))
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = agents.iter().enumerate().map(|(ix, a)| self.row(a, ix == 0, cx).into_any_element()).collect();
            card().id("registry-agents").overflow_y_scroll().children(rows).into_any_element()
        };
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "Agents that speak the Agent Client Protocol. Orbit runs them with npx or uvx, pinned to the version listed, \
                 or runs their own program when it is installed.",
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(Input::new(&self.query).small().prefix(Icon::new(IconName::Search).small().text_color(theme.muted_foreground)).w_full())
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

// ── Custom models and secret variables ───────────────────────────────────

/// How long typing pauses before custom models are saved.
const MODELS_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(600);

struct ModelsFieldState {
    input: Entity<TextareaState>,
    /// Why the last save was refused.
    error: Option<String>,
    /// Typed and not saved yet: the engine's list doesn't replace it.
    saving: bool,
    _save: Option<Task<()>>,
    _change: Subscription,
}

use super::custom_models::{format_models, parse_models};

/// `instance`'s custom models.
pub(super) fn custom_models(app: &Entity<AppState>, instance: &str, cx: &App) -> Vec<CustomModel> {
    state(app, cx).and_then(|s| s.extras(instance).map(|e| e.models.clone())).unwrap_or_default()
}

/// `instance`'s secret variables' names.
pub(super) fn secret_names(app: &Entity<AppState>, instance: &str, cx: &App) -> Vec<String> {
    state(app, cx).and_then(|s| s.extras(instance).map(|e| e.secrets.clone())).unwrap_or_default()
}

/// `instance`'s custom models, one per line (`id | name | options`, see
/// `custom_models`), saved shortly after typing stops.
pub(super) fn custom_models_editor(app: &Entity<AppState>, instance: SharedString, options: &RenderOptions, window: &mut Window, cx: &mut App) -> AnyElement {
    let current = custom_models(app, &instance, cx);
    let field = window.use_keyed_state(SharedString::from(format!("custom-models-{instance}")), cx, {
        let (app, text, instance) = (app.clone(), format_models(&current), instance.clone());
        move |window, cx| {
            let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).placeholder("model-id | Name | effort=low/medium*/high fast").default_value(text));
            let _change = cx.subscribe(&input, move |this: &mut ModelsFieldState, input, event: &InputEvent, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let text = input.read(cx).value().to_string();
                let (app, instance) = (app.clone(), instance.clone());
                this.saving = true;
                this._save = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(MODELS_SAVE_DELAY).await;
                    let reply = cx.update(|cx| {
                        let models = parse_models(&text, &custom_models(&app, &instance, cx));
                        let command = ProvidersCommand::SetCustomModels { instance: instance.to_string(), models };
                        app.update(cx, |app, cx| app.call(Command::Providers(command), cx))
                    });
                    let error = reply.await.err();
                    let _ = this.update(cx, |this, cx| {
                        this.error = error;
                        this.saving = false;
                        cx.notify();
                    });
                }));
            });
            ModelsFieldState { input, error: None, saving: false, _save: None, _change }
        }
    });
    let (input, error, saving) = {
        let field = field.read(cx);
        (field.input.clone(), field.error.clone(), field.saving)
    };
    let focused = input.read(cx).presentation().focus_handle().is_focused(window);
    if !focused && !saving && parse_models(&input.read(cx).value(), &current) != current {
        input.update(cx, |input, cx| input.set_value(format_models(&current), window, cx));
    }
    let theme = cx.theme().clone();
    v_flex()
        .w_full()
        .gap_1()
        .child(div().w_full().font_family(theme.mono_font_family.clone()).child(Textarea::new(&input).disabled(options.is_disabled())))
        .when_some(error, |col, error| col.child(div().text_xs().text_color(theme.danger).child(error)))
        .into_any_element()
}

/// The names of `instance`'s secret variables, each removable, and a way
/// to add one. Values are never shown: they go straight to the engine.
pub(super) fn secrets_editor(app: &Entity<AppState>, instance: SharedString, agent: SharedString, cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let names = secret_names(app, &instance, cx);
    let chips = names.into_iter().map(|name| {
        let (app, remove, instance) = (app.clone(), name.clone(), instance.clone());
        h_flex()
            .gap_1()
            .pl_2()
            .pr_0p5()
            .py_0p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_xs()
            .font_family(theme.mono_font_family.clone())
            .child(name.clone())
            .child(
                Button::new(SharedString::from(format!("remove-secret-{instance}-{name}")))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .tooltip(format!("Remove {name}"))
                    .on_click(move |_, window, cx| {
                        let command = ProvidersCommand::SetSecret { instance: instance.to_string(), name: remove.clone(), value: None };
                        send(&app, command, window, cx);
                    }),
            )
    });
    let app = app.clone();
    h_flex()
        .w_full()
        .flex_wrap()
        .gap_2()
        .children(chips)
        .child(
            Button::new(SharedString::from(format!("add-secret-{instance}")))
                .outline()
                .small()
                .icon(Icon::new(Lucide::KeyRound))
                .label("Add secret…")
                .on_click(move |_, window, cx| add_secret(app.clone(), instance.clone(), agent.clone(), window, cx)),
        )
        .into_any_element()
}

/// Sends a command whose answer is only worth showing when it fails.
pub(super) fn send(app: &Entity<AppState>, command: ProvidersCommand, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Providers(command), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        if let Err(message) = task.await {
            let _ = handle.update(cx, |_, window, cx| window.push_notification(crate::notify::error(message), cx));
        }
    })
    .detach();
}

/// Asks for a secret's name and value.
fn add_secret(app: Entity<AppState>, instance: SharedString, agent: SharedString, window: &mut Window, cx: &mut App) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("API_KEY"));
    let value = cx.new(|cx| InputState::new(window, cx).placeholder("Value").masked(true));
    let focus = name.clone();
    window.defer(cx, move |window, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (name, value, app, instance) = (name.clone(), value.clone(), app.clone(), instance.clone());
        let theme = cx.theme().clone();
        let label = |text: &'static str| div().text_sm().font_weight(FontWeight::MEDIUM).child(text);
        dialog
            .title(format!("Add a secret for {agent}"))
            .w(px(440.))
            .child(
                v_flex()
                    .gap_3()
                    .child(v_flex().gap_1p5().child(label("Name")).child(Input::new(&name)))
                    .child(v_flex().gap_1p5().child(label("Value")).child(Input::new(&value).mask_toggle()))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        "The agent gets it as an environment variable when it starts. Orbit keeps the value in the system \
                         keychain (or a file only you can read where there is none), never in its settings or logs.",
                    )),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("save-secret").primary().label("Save secret"))),
            )
            .on_ok(move |_, window, cx| {
                let key = name.read(cx).value().trim().to_owned();
                let secret = value.read(cx).value().to_string();
                if key.is_empty() || secret.is_empty() {
                    return false;
                }
                let command = ProvidersCommand::SetSecret { instance: instance.to_string(), name: key, value: Some(secret) };
                send(&app, command, window, cx);
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use super::{registry_matches, registry_meta};
    use orbit_proto::{RegistryAgent, RegistryLaunch};

    #[test]
    fn the_registry_filter_matches_every_word_anywhere() {
        let agent = RegistryAgent {
            id: "gemini".into(),
            name: "Gemini CLI".into(),
            description: "Google's coding agent".into(),
            authors: vec!["Google".into()],
            ..Default::default()
        };
        assert!(registry_matches(&agent, ""));
        assert!(registry_matches(&agent, "gem coding"));
        assert!(registry_matches(&agent, "GOOGLE"));
        assert!(!registry_matches(&agent, "gemini python"));
    }

    #[test]
    fn a_registry_row_says_how_it_runs_or_why_it_cant() {
        let mut agent = RegistryAgent {
            license: Some("Apache-2.0".into()),
            launch: Some(RegistryLaunch { binary: "npx".into(), ..Default::default() }),
            ..Default::default()
        };
        assert_eq!(registry_meta(&agent), "Runs with npx · Apache-2.0");
        agent.launch = None;
        agent.unavailable = Some("Install uv first.".into());
        assert_eq!(registry_meta(&agent), "Install uv first.");
        agent.added = Some("gemini".into());
        assert_eq!(registry_meta(&agent), "Apache-2.0");
    }
}

#[cfg(test)]
mod update_all_tests {
    use orbit_proto::{TermId, UpdateOutcome, UpdateStarted};

    use super::update_all_summary;

    #[test]
    fn update_all_says_who_updates_who_waits_and_who_moved() {
        let started = vec![
            UpdateStarted { instance: "claude".into(), outcome: UpdateOutcome::Running { term: TermId(1), command: "claude update".into() } },
            UpdateStarted { instance: "codex".into(), outcome: UpdateOutcome::Queued },
            UpdateStarted { instance: "opencode".into(), outcome: UpdateOutcome::Queued },
            UpdateStarted { instance: "gemini".into(), outcome: UpdateOutcome::Repinned { version: "0.5.0".into() } },
            UpdateStarted { instance: "kiro".into(), outcome: UpdateOutcome::Failed { message: "The ACP registry no longer lists that agent.".into() } },
        ];
        let name = |id: &str| id[..1].to_uppercase() + &id[1..];
        assert_eq!(
            update_all_summary(&started, name),
            "Updating Claude. Then Codex, Opencode, one at a time. Gemini now runs 0.5.0. Kiro: The ACP registry no longer lists that agent."
        );
    }
}
