//! Workflows: durable multi-step runs written as TOML files.
//!
//! A master–detail page. The list filters runs to what needs you (a
//! question or a pause), what is running, or everything; a fourth tab lists
//! the workflow files. A run's detail is its feed: each step with its
//! status, output, thread and child run, the open question with its
//! choices, and Pause, Resume and Cancel. A file's detail is its editor,
//! with Save and Start.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputState};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::shell::{Route, Workspace};
use crate::{format, ui};

gpui_kit::actions!(orbit_workflows, [
    /// The Workflows page: durable multi-step runs.
    GoWorkflows
]);

/// What the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    NeedsYou,
    Running,
    All,
    Files,
}

impl Filter {
    const ALL: [Filter; 4] = [Filter::NeedsYou, Filter::Running, Filter::All, Filter::Files];

    /// Whether a run belongs in the list.
    pub fn shows(self, run: &WorkflowRun) -> bool {
        match self {
            Filter::NeedsYou => run.status.needs_you(),
            Filter::Running => run.status == WorkflowStatus::Running,
            Filter::All => true,
            Filter::Files => false,
        }
    }
}

/// A new workflow's starting text.
const TEMPLATE: &str = r#"title = "New workflow"
# project = "~/code/my-project"
# input = { version = "string" }

# [[trigger]]
# daily = "09:00"        # or every = 30, webhook = true, new_issue = true, new_pr = true

[[step]]
id = "look"
agent = "Look at the open issues and pick the most urgent one."
returns = { issue = "string", why = "string" }

[[step]]
id = "confirm"
ask = "Work on {{steps.look.issue}}? {{steps.look.why}}"
choices = ["Yes", "No"]

[[step]]
id = "skip"
when = "{{steps.confirm.answer}} != Yes"
stop = "Skipped."

[[step]]
id = "fix"
agent = "Fix {{steps.look.issue}} and open a pull request."
"#;

pub struct WorkflowsView {
    app: Entity<AppState>,
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    filter: Filter,
    selected: Option<WorkflowRunId>,
    file: Option<String>,
    split: Entity<ResizableState>,
    editor: Entity<EditorState>,
    name: Entity<InputState>,
    input: Entity<InputState>,
    answer: Entity<InputState>,
    /// The file the editor holds (`None`: a new one).
    editing: Option<String>,
    error: Option<String>,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl WorkflowsView {
    pub fn new(app: Entity<AppState>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| EditorState::new(window, cx).language("toml").line_number(true).soft_wrap(false));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("release"));
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Input, a JSON object: {\"version\": \"1.4\"}"));
        let answer = cx.new(|cx| InputState::new(window, cx).placeholder("Your answer"));
        let subscriptions = vec![cx.observe(&app, |this, app, cx| {
            if let Some(id) = this.selected
                && app.read(cx).state().workflow_run(id).is_none()
            {
                this.selected = None;
            }
            cx.notify();
        })];
        Self {
            app,
            workspace,
            focus: cx.focus_handle(),
            filter: Filter::NeedsYou,
            selected: None,
            file: None,
            split: cx.new(|_| ResizableState::default()),
            editor,
            name,
            input,
            answer,
            editing: None,
            error: None,
            busy: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn focus(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let handle = this.read(cx).focus.clone();
        handle.focus(window, cx);
    }

    /// Shown: start on what needs you, or on everything when nothing does.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        let state = self.app.read(cx).state();
        if self.filter == Filter::NeedsYou && state.workflows_needing_you() == 0 {
            self.filter = if state.workflow_runs.is_empty() && !state.workflows.is_empty() { Filter::Files } else { Filter::All };
        }
        if self.selected.is_none() {
            let filter = self.filter;
            self.selected = self.app.read(cx).state().workflow_runs.iter().find(|r| filter.shows(r)).map(|r| r.id);
        }
        cx.notify();
    }

    fn set_filter(&mut self, filter: Filter, window: &mut Window, cx: &mut Context<Self>) {
        self.filter = filter;
        self.error = None;
        if filter == Filter::Files {
            let first = self.app.read(cx).state().workflows.first().map(|d| d.name.clone());
            if self.file.is_none()
                && let Some(name) = first
            {
                self.open_file(Some(name), window, cx);
            }
        } else if self.selected.is_none_or(|id| !self.app.read(cx).state().workflow_run(id).is_some_and(|r| filter.shows(r))) {
            self.selected = self.app.read(cx).state().workflow_runs.iter().find(|r| filter.shows(r)).map(|r| r.id);
        }
        cx.notify();
    }

    pub fn select_run(&mut self, id: WorkflowRunId, cx: &mut Context<Self>) {
        if !self.filter.shows_or_files(self.app.read(cx).state().workflow_run(id)) {
            self.filter = Filter::All;
        }
        self.selected = Some(id);
        self.answer.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Puts a file (or a new one) in the editor.
    fn open_file(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let source = match &name {
            Some(name) => self.app.read(cx).state().workflows.iter().find(|d| d.name == *name).map(|d| d.source.clone()).unwrap_or_default(),
            None => TEMPLATE.to_owned(),
        };
        self.file = name.clone();
        self.editing = name.clone();
        self.error = None;
        self.editor.update(cx, |state, cx| state.set_value(source, window, cx));
        self.name.update(cx, |state, cx| state.set_value(name.unwrap_or_default(), window, cx));
        cx.notify();
    }

    fn call(&mut self, command: WorkflowCommand, window: &mut Window, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, Reply, &mut Window, &mut Context<Self>) + 'static) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let task = self.app.update(cx, |app, cx| app.call(Command::Workflow(command), cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(reply) => done(this, reply, window, cx),
                    Err(message) => this.error = Some(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.error = Some("Name the file first.".into());
            cx.notify();
            return;
        }
        let source = self.editor.read(cx).value().to_string();
        self.call(WorkflowCommand::Save { name: name.clone(), source }, window, cx, move |this, _, _, cx| {
            this.file = Some(name.clone());
            this.editing = Some(name);
            cx.notify();
        });
    }

    fn start(&mut self, workflow: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.read(cx).value().trim().to_owned();
        self.call(WorkflowCommand::Start { workflow, input, key: String::new() }, window, cx, |this, reply, _, cx| {
            if let Reply::Workflow(WorkflowReply::Started(id)) = reply {
                this.filter = Filter::All;
                this.selected = Some(id);
                cx.notify();
            }
        });
    }

    fn answer(&mut self, run: WorkflowRunId, answer: String, window: &mut Window, cx: &mut Context<Self>) {
        self.call(WorkflowCommand::Answer { run, answer }, window, cx, |this, _, window, cx| {
            this.answer.update(cx, |state, cx| state.set_value("", window, cx));
        });
    }

    fn simple(&mut self, command: WorkflowCommand, window: &mut Window, cx: &mut Context<Self>) {
        self.call(command, window, cx, |_, _, _, _| {});
    }

    fn confirm_cancel(&mut self, run: WorkflowRunId, title: String, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(format!("Cancel “{title}”?"))
                .description("Its agent turns stop and the runs it started are cancelled too. A cancelled run can't be resumed.")
                .confirm()
                .ok_text("Cancel run")
                .cancel_text("Keep running")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| this.simple(WorkflowCommand::Cancel { run, reason: String::new() }, window, cx));
                    true
                })
        });
    }

    fn confirm_delete(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, name) = (view.clone(), name.clone());
            alert
                .title(format!("Delete “{name}.toml”?"))
                .description("The file is removed. Runs it already started keep going and stay in the list.")
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let name = name.clone();
                    let _ = view.update(cx, |this, cx| {
                        this.call(WorkflowCommand::Delete { name }, window, cx, |this, _, window, cx| {
                            let first = this.app.read(cx).state().workflows.first().map(|d| d.name.clone());
                            this.file = None;
                            if first.is_some() {
                                this.open_file(first, window, cx);
                            }
                        })
                    });
                    true
                })
        });
    }

    fn open_thread(&self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.workspace.update(cx, |workspace, cx| workspace.navigate(Route::Thread(thread), window, cx));
    }

    // ── Rendering ────────────────────────────────────────────────────────

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let needs = state.workflows_needing_you();
        let running = state.workflow_runs.iter().filter(|r| r.status == WorkflowStatus::Running).count();
        let index = Filter::ALL.iter().position(|f| *f == self.filter).unwrap_or(0);
        h_flex()
            .flex_none()
            .h_11()
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(Lucide::ListChecks).small().text_color(theme.muted_foreground))
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Workflows"))
            .child(
                TabBar::new("workflows-filter")
                    .segmented()
                    .small()
                    .selected_index(index)
                    .on_click(cx.listener(|this, ix: &usize, window, cx| this.set_filter(Filter::ALL[*ix], window, cx)))
                    .child(Tab::new().label(if needs > 0 { format!("Needs you {needs}") } else { "Needs you".into() }))
                    .child(Tab::new().label(if running > 0 { format!("Running {running}") } else { "Running".into() }))
                    .child(Tab::new().label("All"))
                    .child(Tab::new().label("Files")),
            )
            .child(div().flex_1())
            .child(
                Button::new("workflows-new")
                    .small()
                    .icon(Icon::new(IconName::Plus))
                    .label("New workflow")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.filter = Filter::Files;
                        this.open_file(None, window, cx);
                    })),
            )
    }

    fn render_runs(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let now = now_ms();
        let runs: Vec<WorkflowRun> = state.workflow_runs.iter().filter(|r| self.filter.shows(r)).cloned().collect();
        if runs.is_empty() {
            let text = match self.filter {
                Filter::NeedsYou => "Nothing needs you. Questions and paused runs show up here.",
                Filter::Running => "No run is going.",
                _ => "No runs yet. Start one from Files.",
            };
            return div().p_4().text_sm().text_color(theme.muted_foreground).child(text).into_any_element();
        }
        v_flex()
            .id("workflow-runs")
            .size_full()
            .overflow_y_scroll()
            .py_1()
            .children(runs.into_iter().map(|run| {
                let id = run.id;
                let selected = self.selected == Some(id);
                let line = format!("{} · {} · {}", run.workflow, status_text(&run.status), format::relative_time(run.created_ms, now));
                div().px_1p5().py_0p5().child(
                    h_flex()
                        .id(("workflow-run", id.0))
                        .w_full()
                        .px_2()
                        .py_1p5()
                        .gap_2()
                        .rounded(theme.radius)
                        .cursor_default()
                        .when(selected, |el| el.bg(theme.list_active))
                        .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
                        .on_click(cx.listener(move |this, _, _, cx| this.select_run(id, cx)))
                        .child(status_icon(&run.status, cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(div().truncate().text_sm().when(selected, |el| el.font_weight(FontWeight::MEDIUM)).child(run.title.clone()))
                                .child(div().truncate().text_xs().text_color(theme.muted_foreground).child(line)),
                        ),
                )
            }))
            .into_any_element()
    }

    fn render_files(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let defs = self.app.read(cx).state().workflows.clone();
        if defs.is_empty() {
            return div()
                .p_4()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("No workflow files yet. Make one with New workflow.")
                .into_any_element();
        }
        v_flex()
            .id("workflow-files")
            .size_full()
            .overflow_y_scroll()
            .py_1()
            .children(defs.into_iter().map(|def| {
                let selected = self.file.as_deref() == Some(def.name.as_str());
                let name = def.name.clone();
                let line = if def.error.is_empty() {
                    let mut parts = vec![format!("{} steps", def.steps.len())];
                    parts.extend(def.triggers.iter().cloned());
                    parts.join(" · ")
                } else {
                    "Doesn't load".to_owned()
                };
                div().px_1p5().py_0p5().child(
                    h_flex()
                        .id(SharedString::from(format!("workflow-file-{}", def.name)))
                        .w_full()
                        .px_2()
                        .py_1p5()
                        .gap_2()
                        .rounded(theme.radius)
                        .cursor_default()
                        .when(selected, |el| el.bg(theme.list_active))
                        .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_file(Some(name.clone()), window, cx)))
                        .child(
                            Icon::new(if def.error.is_empty() { Lucide::FileCode } else { Lucide::OctagonAlert })
                                .small()
                                .text_color(if def.error.is_empty() { theme.muted_foreground } else { theme.danger }),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(div().truncate().text_sm().child(def.title.clone()))
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(if def.error.is_empty() { theme.muted_foreground } else { theme.danger })
                                        .child(line),
                                ),
                        ),
                )
            }))
            .into_any_element()
    }

    fn render_error(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        self.error.as_ref().map(|message| {
            h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(theme.danger)
                .child(Icon::new(IconName::CircleAlert).xsmall())
                .child(message.clone())
                .into_any_element()
        })
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let def = self.editing.as_ref().and_then(|n| state.workflows.iter().find(|d| d.name == *n)).cloned();
        let folder = def.as_ref().map(|d| d.path.clone()).unwrap_or_default();
        let loads = def.as_ref().is_some_and(|d| d.error.is_empty());
        let name_for_start = self.editing.clone();
        let name_for_delete = self.editing.clone();
        v_flex()
            .size_full()
            .min_h_0()
            .px_5()
            .py_4()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().w(rems(14.)).child(Input::new(&self.name).small().disabled(self.editing.is_some())))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(".toml"))
                    .child(div().flex_1())
                    .when_some(name_for_delete, |el, name| {
                        el.child(
                            Button::new("workflow-delete")
                                .ghost()
                                .small()
                                .icon(Lucide::Trash)
                                .tooltip("Delete this file")
                                .on_click(cx.listener(move |this, _, window, cx| this.confirm_delete(name.clone(), window, cx))),
                        )
                    })
                    .child(
                        Button::new("workflow-save")
                            .small()
                            .primary()
                            .label("Save")
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
            .when_some(def.as_ref().filter(|d| !d.error.is_empty()), |el, d| {
                el.child(
                    h_flex()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(theme.radius)
                        .bg(theme.danger.opacity(0.08))
                        .text_sm()
                        .child(Icon::new(Lucide::OctagonAlert).small().text_color(theme.danger))
                        .child(div().flex_1().child(format!("This file doesn't load: {}", d.error))),
                )
            })
            .children(self.render_error(cx))
            .child(
                div()
                    .flex_1()
                    .min_h(rems(16.))
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .child(Editor::new(&self.editor).bordered(false).h_full()),
            )
            .when(loads, |el| {
                let name = name_for_start.clone().unwrap_or_default();
                el.child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.input).small()))
                        .child(
                            Button::new("workflow-start")
                                .small()
                                .icon(IconName::Play)
                                .label("Start run")
                                .loading(self.busy)
                                .on_click(cx.listener(move |this, _, window, cx| this.start(name.clone(), window, cx))),
                        ),
                )
            })
            .when(!folder.is_empty(), |el| el.child(div().text_xs().text_color(theme.muted_foreground).child(folder)))
            .into_any_element()
    }

    fn render_run(&self, id: WorkflowRunId, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let Some(run) = state.workflow_run(id).cloned() else {
            return ui::empty_state(Icon::new(Lucide::ListChecks), "Pick a run", "Its steps, questions and output show here.", None, cx).into_any_element();
        };
        let now = now_ms();
        let parent = run.parent.and_then(|p| state.workflow_run(p)).map(|p| (p.id, p.title.clone()));
        let title = run.title.clone();
        let mut buttons = h_flex().gap_1();
        match &run.status {
            WorkflowStatus::Running => {
                buttons = buttons.child(
                    Button::new("workflow-pause")
                        .small()
                        .outline()
                        .icon(IconName::Pause)
                        .label("Pause")
                        .on_click(cx.listener(move |this, _, window, cx| this.simple(WorkflowCommand::Pause { run: id }, window, cx))),
                );
            }
            WorkflowStatus::Paused(_) | WorkflowStatus::Failed(_) => {
                buttons = buttons.child(
                    Button::new("workflow-resume")
                        .small()
                        .primary()
                        .icon(IconName::Play)
                        .label("Resume")
                        .loading(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| this.simple(WorkflowCommand::Resume { run: id }, window, cx))),
                );
            }
            _ => {}
        }
        if run.status.is_open() {
            buttons = buttons.child(
                Button::new("workflow-cancel")
                    .small()
                    .ghost()
                    .label("Cancel run…")
                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_cancel(id, title.clone(), window, cx))),
            );
        }
        let header = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(status_icon(&run.status, cx))
                    .child(div().flex_1().min_w_0().truncate().text_lg().font_weight(FontWeight::SEMIBOLD).child(run.title.clone()))
                    .child(buttons),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child(format!(
                "{} · started by {} · {}",
                run.workflow,
                run.reason,
                format::relative_time(run.created_ms, now)
            )))
            .when_some(parent, |el, (pid, ptitle)| {
                el.child(
                    h_flex().child(
                        Button::new("workflow-parent")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowLeft)
                            .label(format!("Part of “{ptitle}”"))
                            .on_click(cx.listener(move |this, _, _, cx| this.select_run(pid, cx))),
                    ),
                )
            });
        let banner = match &run.status {
            WorkflowStatus::Waiting(question) => Some(self.render_question(id, question, cx)),
            WorkflowStatus::Paused(why) | WorkflowStatus::Failed(why) | WorkflowStatus::Cancelled(why) | WorkflowStatus::Stopped(why) => {
                let danger = matches!(run.status, WorkflowStatus::Failed(_));
                Some(
                    h_flex()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(theme.radius)
                        .bg(if danger { theme.danger.opacity(0.08) } else { theme.muted })
                        .text_sm()
                        .child(status_icon(&run.status, cx))
                        .child(div().flex_1().child(why.clone()))
                        .into_any_element(),
                )
            }
            _ => None,
        };
        let input = (!run.input.trim().is_empty() && run.input.trim() != "{}").then(|| {
            v_flex().gap_1().child(ui::section_label("Input", cx).px_0().pt_0()).child(code_block(&run.input, cx))
        });
        let steps = v_flex().gap_1().children(run.steps.iter().map(|step| self.render_step(step, cx)));
        v_flex()
            .id("workflow-run-detail")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(52.))
                    .px_6()
                    .py_5()
                    .gap_5()
                    .child(header)
                    .children(banner)
                    .children(self.render_error(cx))
                    .child(v_flex().gap_2().child(ui::section_label("Steps", cx).px_0().pt_0()).child(steps))
                    .children(input),
            )
            .into_any_element()
    }

    fn render_question(&self, id: WorkflowRunId, question: &Question, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut answers = h_flex().gap_1().flex_wrap();
        if question.choices.is_empty() {
            answers = answers.child(div().w(rems(20.)).child(Input::new(&self.answer).small())).child(
                Button::new("workflow-answer")
                    .small()
                    .primary()
                    .label("Answer")
                    .loading(self.busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let text = this.answer.read(cx).value().to_string();
                        this.answer(id, text, window, cx);
                    })),
            );
        } else {
            for (i, choice) in question.choices.iter().enumerate() {
                let choice = choice.clone();
                let button = Button::new(SharedString::from(format!("workflow-choice-{i}"))).small().label(choice.clone());
                let button = if i == 0 { button.primary() } else { button.outline() };
                answers = answers.child(button.on_click(cx.listener(move |this, _, window, cx| this.answer(id, choice.clone(), window, cx))));
            }
        }
        v_flex()
            .gap_2()
            .px_3()
            .py_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.primary.opacity(0.4))
            .bg(theme.primary.opacity(0.06))
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(Lucide::MessageCircleQuestionMark).small().text_color(theme.primary))
                    .child(div().flex_1().text_sm().font_weight(FontWeight::MEDIUM).child(question.title.clone())),
            )
            .child(
                h_flex().gap_2().child(answers).child(div().flex_1()).child(
                    Button::new("workflow-withdraw")
                        .ghost()
                        .xsmall()
                        .label("Withdraw")
                        .tooltip("Take the question back: the step goes on with no answer")
                        .on_click(cx.listener(move |this, _, window, cx| this.simple(WorkflowCommand::Withdraw { run: id }, window, cx))),
                ),
            )
            .into_any_element()
    }

    fn render_step(&self, step: &StepRecord, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (icon, color) = match step.status {
            StepStatus::Done => (Icon::new(IconName::CircleCheck), theme.success),
            StepStatus::Skipped => (Icon::new(Lucide::CircleMinus), theme.muted_foreground),
            StepStatus::Failed => (Icon::new(Lucide::OctagonX), theme.danger),
            StepStatus::Running => (Icon::new(Lucide::CircleDashed), theme.primary),
            StepStatus::Waiting => (Icon::new(Lucide::Hourglass), theme.warning),
            StepStatus::Pending => (Icon::new(Lucide::Circle), theme.muted_foreground),
        };
        let thread = step.thread;
        let child = step.child;
        let output = summary_of(&step.output);
        let note = match step.status {
            StepStatus::Waiting if step.retry_ms > 0 => Some(format!("Retrying {}", crate::automations::in_text(step.retry_ms, now_ms()))),
            _ if step.attempts > 1 => Some(format!("attempt {}", step.attempts)),
            _ => None,
        };
        v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(icon.small().text_color(color))
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(step.id.clone()))
                    .when_some(note, |el, note| el.child(div().text_xs().text_color(theme.muted_foreground).child(note)))
                    .child(div().flex_1())
                    .when_some(thread, |el, thread| {
                        el.child(
                            Button::new(SharedString::from(format!("workflow-thread-{}", step.id)))
                                .ghost()
                                .xsmall()
                                .icon(Lucide::MessageSquare)
                                .label("Open thread")
                                .on_click(cx.listener(move |this, _, window, cx| this.open_thread(thread, window, cx))),
                        )
                    })
                    .when_some(child, |el, child| {
                        el.child(
                            Button::new(SharedString::from(format!("workflow-child-{}", step.id)))
                                .ghost()
                                .xsmall()
                                .icon(Lucide::CornerUpRight)
                                .label("Open run")
                                .on_click(cx.listener(move |this, _, _, cx| this.select_run(child, cx))),
                        )
                    }),
            )
            .when(!step.error.is_empty(), |el| el.child(div().pl_6().text_xs().text_color(theme.danger).child(step.error.clone())))
            .when(!output.is_empty(), |el| el.child(div().pl_6().child(code_block(&output, cx))))
            .into_any_element()
    }
}

impl Filter {
    fn shows_or_files(self, run: Option<&WorkflowRun>) -> bool {
        run.is_some_and(|r| self.shows(r))
    }
}

fn status_text(status: &WorkflowStatus) -> &'static str {
    match status {
        WorkflowStatus::Running => "Running",
        WorkflowStatus::Waiting(_) => "Needs your answer",
        WorkflowStatus::Paused(_) => "Paused",
        WorkflowStatus::Succeeded => "Succeeded",
        WorkflowStatus::Failed(_) => "Failed",
        WorkflowStatus::Cancelled(_) => "Cancelled",
        WorkflowStatus::Stopped(_) => "Stopped",
    }
}

fn status_icon(status: &WorkflowStatus, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (icon, color) = match status {
        WorkflowStatus::Running => (Icon::new(Lucide::CircleDashed), theme.primary),
        WorkflowStatus::Waiting(_) => (Icon::new(Lucide::MessageCircleQuestionMark), theme.warning),
        WorkflowStatus::Paused(_) => (Icon::new(Lucide::CirclePause), theme.warning),
        WorkflowStatus::Succeeded => (Icon::new(IconName::CircleCheck), theme.success),
        WorkflowStatus::Failed(_) => (Icon::new(Lucide::OctagonX), theme.danger),
        WorkflowStatus::Cancelled(_) => (Icon::new(Lucide::CircleMinus), theme.muted_foreground),
        WorkflowStatus::Stopped(_) => (Icon::new(Lucide::CircleStop), theme.muted_foreground),
    };
    icon.small().text_color(color)
}

/// A step's output as people read it: the agent's typed fields or text,
/// a command's output, an answer.
pub fn summary_of(output: &str) -> String {
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
    let Ok(value) = sonic_rs::from_str::<sonic_rs::Value>(output) else { return output.trim().to_owned() };
    let Some(object) = value.as_object() else { return output.trim().to_owned() };
    let mut lines = Vec::new();
    for (key, v) in object.iter() {
        let text = if v.is_null() {
            continue;
        } else if let Some(s) = v.as_str() {
            s.trim().to_owned()
        } else {
            sonic_rs::to_string(v).unwrap_or_default()
        };
        if text.is_empty() || (key == "withdrawn" && text == "false") || (key == "code" && text == "0") {
            continue;
        }
        let text = if text.chars().count() > 400 { format!("{}…", text.chars().take(400).collect::<String>()) } else { text };
        lines.push(format!("{key}: {text}"));
    }
    lines.join("\n")
}

fn code_block(text: &str, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .px_2()
        .py_1p5()
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_xs()
        .font_family(theme.mono_font_family.clone())
        .text_color(theme.muted_foreground)
        .child(text.to_owned())
}

impl Render for WorkflowsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (list, detail) = if self.filter == Filter::Files {
            (self.render_files(cx), self.render_editor(cx))
        } else {
            let detail = match self.selected {
                Some(id) => self.render_run(id, cx),
                None => ui::empty_state(
                    Icon::new(Lucide::ListChecks),
                    "Workflows",
                    "Durable, multi-step runs: agents, commands and questions for you, written as TOML files. Pick a run to follow it.",
                    None,
                    cx,
                )
                .into_any_element(),
            };
            (self.render_runs(cx), detail)
        };
        v_flex()
            .size_full()
            .key_context("Workflows")
            .track_focus(&self.focus)
            .bg(theme.background)
            .child(self.render_toolbar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("workflows")
                        .with_state(&self.split)
                        .child(
                            resizable_panel()
                                .size(px(320.))
                                .size_range(px(240.)..px(520.))
                                .child(v_flex().size_full().border_r_1().border_color(theme.border).child(list)),
                        )
                        .child(resizable_panel().child(div().size_full().min_w_0().child(detail))),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::{Filter, TEMPLATE, summary_of};

    #[test]
    fn filters_sort_runs_by_what_they_need() {
        let run = |status| WorkflowRun { status, ..Default::default() };
        let waiting = run(WorkflowStatus::Waiting(Question::default()));
        let paused = run(WorkflowStatus::Paused("x".into()));
        let going = run(WorkflowStatus::Running);
        let done = run(WorkflowStatus::Succeeded);
        assert!(Filter::NeedsYou.shows(&waiting) && Filter::NeedsYou.shows(&paused));
        assert!(!Filter::NeedsYou.shows(&going) && !Filter::NeedsYou.shows(&done));
        assert!(Filter::Running.shows(&going) && !Filter::Running.shows(&waiting));
        assert!(Filter::All.shows(&done));
        assert!(!Filter::Files.shows(&going));
    }

    #[test]
    fn outputs_read_as_fields() {
        assert_eq!(summary_of(r#"{"label":"bug","urgent":true,"text":""}"#), "label: bug\nurgent: true");
        assert_eq!(summary_of(r#"{"stdout":"ok","stderr":"","code":0}"#), "stdout: ok");
        assert_eq!(summary_of(r#"{"answer":"Ship","withdrawn":false}"#), "answer: Ship");
        assert_eq!(summary_of(""), "");
        // The template parses.
        assert!(orbit_core::workflows::parse("new", TEMPLATE).is_ok());
    }
}
