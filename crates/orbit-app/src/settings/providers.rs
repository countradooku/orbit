//! Settings › Agents' way into the engine's provider extras
//! (`ProvidersCommand`), until the Providers page is rebuilt: each agent's
//! update ("Update now" runs its updater in a terminal shown in a dialog),
//! custom models and secret variables, and the ACP registry (browse it, add
//! an agent).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::setting::{RenderOptions, SettingField};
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

/// The model ids in `text`, one per line, keeping what `current` knows of
/// each (its name and context window).
fn parse_models(text: &str, current: &[CustomModel]) -> Vec<CustomModel> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|slug| current.iter().find(|m| m.slug == slug).cloned().unwrap_or_else(|| CustomModel { slug: slug.to_owned(), ..Default::default() }))
        .collect()
}

fn format_models(models: &[CustomModel]) -> String {
    models.iter().map(|m| m.slug.as_str()).collect::<Vec<_>>().join("\n")
}

/// `instance`'s custom models, one id per line, saved shortly after typing
/// stops.
pub(super) fn custom_models_field(app: Entity<AppState>, instance: &'static str) -> SettingField<SharedString> {
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let current = state(&app, cx).and_then(|s| s.extras(instance).map(|e| e.models.clone())).unwrap_or_default();
        let field = window.use_keyed_state(SharedString::from(format!("custom-models-{instance}")), cx, {
            let (app, text) = (app.clone(), format_models(&current));
            move |window, cx| {
                let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).placeholder("model-id").default_value(text));
                let _change = cx.subscribe(&input, move |this: &mut ModelsFieldState, input, event: &InputEvent, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let text = input.read(cx).value().to_string();
                    let app = app.clone();
                    this.saving = true;
                    this._save = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(MODELS_SAVE_DELAY).await;
                        let reply = cx.update(|cx| {
                            let current = state(&app, cx).and_then(|s| s.extras(instance).map(|e| e.models.clone())).unwrap_or_default();
                            let models = parse_models(&text, &current);
                            let command = ProvidersCommand::SetCustomModels { instance: instance.to_owned(), models };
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
    })
}

/// The names of `instance`'s secret variables, each removable, and a way
/// to add one. Values are never shown: they go straight to the engine.
pub(super) fn secrets_field(app: Entity<AppState>, instance: &'static str, agent: &'static str) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| {
        let theme = cx.theme().clone();
        let names = state(&app, cx).and_then(|s| s.extras(instance).map(|e| e.secrets.clone())).unwrap_or_default();
        let chips = names.into_iter().map(|name| {
            let (app, remove) = (app.clone(), name.clone());
            h_flex()
                .gap_1()
                .pl_2()
                .pr_0p5()
                .py_0p5()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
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
                            let command = ProvidersCommand::SetSecret { instance: instance.to_owned(), name: remove.clone(), value: None };
                            send(&app, command, window, cx);
                        }),
                )
        });
        let app = app.clone();
        h_flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .children(chips)
            .child(
                Button::new(SharedString::from(format!("add-secret-{instance}")))
                    .outline()
                    .small()
                    .icon(Icon::new(Lucide::KeyRound))
                    .label("Add secret…")
                    .on_click(move |_, window, cx| add_secret(app.clone(), instance, agent, window, cx)),
            )
    })
}

/// Sends a command whose answer is only worth showing when it fails.
fn send(app: &Entity<AppState>, command: ProvidersCommand, window: &mut Window, cx: &mut App) {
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
fn add_secret(app: Entity<AppState>, instance: &'static str, agent: &'static str, window: &mut Window, cx: &mut App) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("API_KEY"));
    let value = cx.new(|cx| InputState::new(window, cx).placeholder("Value").masked(true));
    let focus = name.clone();
    window.defer(cx, move |window, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (name, value, app) = (name.clone(), value.clone(), app.clone());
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
                send(&app, ProvidersCommand::SetSecret { instance: instance.to_owned(), name: key, value: Some(secret) }, window, cx);
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use super::{format_models, parse_models};
    use orbit_proto::CustomModel;

    #[test]
    fn custom_models_are_one_id_per_line_and_keep_what_is_known() {
        let known = CustomModel { slug: "next".into(), name: "Next".into(), context_window: 1_000 };
        let models = parse_models(" next \n\n other\n", std::slice::from_ref(&known));
        assert_eq!(models, [known.clone(), CustomModel { slug: "other".into(), ..Default::default() }]);
        assert_eq!(format_models(&models), "next\nother");
        assert!(parse_models("  \n", &[]).is_empty());
    }
}
