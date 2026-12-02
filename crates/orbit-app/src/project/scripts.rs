//! The run target editor and the targets' own keys.
//!
//! * [`open_editor`] adds or edits a project's run target: its name, icon
//!   (the kind of command), the command with a **Test** that runs it once
//!   in the project's folder, the address it serves, and a key of its own.
//!   Problems show under their field when Save is pressed, a key's clash as
//!   soon as it is pressed. Settings › Projects and the thread header's Run
//!   menu open it.
//! * A target's key lives on this computer (`ShellPrefs::target_keys`) and
//!   runs the target in the thread in front, when that thread's project has
//!   it ([`RunProjectTarget`]).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::runs::kind_icon;
use crate::app_state::AppState;
use crate::prefs::TargetKey;

/// Runs a project's target in the thread in front, if it is in that
/// project; otherwise the key goes on to the next binding.
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = project, no_json)]
pub struct RunProjectTarget {
    pub project: u64,
    pub name: String,
}

/// Runs the target whose id is `id` in the thread in front, when its
/// project has one: `script.<id>.run` in keybindings.json, the id being the
/// target's name in lowercase with dashes ([`script_id`]). Otherwise the key
/// goes on to the next binding.
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = project, no_json)]
pub struct RunScript {
    pub id: String,
}

/// A target's id in `script.<id>.run`: its name in lowercase, each run of
/// other characters a dash ("Dev server" is `dev-server`).
pub fn script_id(name: &str) -> String {
    let mut id = String::with_capacity(name.len());
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            id.push(c);
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    id.trim_end_matches('-').to_owned()
}

/// The id in `script.<id>.run`, when `command` is one.
pub fn command_script_id(command: &str) -> Option<&str> {
    let id = command.strip_prefix("script.")?.strip_suffix(".run")?;
    let valid = id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    valid.then_some(id)
}

pub fn init(cx: &mut App) {
    bind_keys(cx);
}

/// Binds every target key the user set.
fn bind_keys(cx: &mut App) {
    let bindings = crate::prefs::get(cx)
        .target_keys
        .iter()
        .filter_map(|k| {
            let action = RunProjectTarget { project: k.project, name: k.target.clone() };
            let context = KeyBindingContextPredicate::parse("Thread").ok().map(std::rc::Rc::new);
            KeyBinding::load(&k.keys, Box::new(action), context, false, None, cx)
                .inspect_err(|err| log::warn!("run target key {} failed: {err}", k.keys))
                .ok()
        })
        .collect();
    crate::keymap::set_target_bindings(bindings, cx);
}

/// The key a target runs with, if the user gave it one.
pub fn key_of(project: ProjectId, target: &str, cx: &App) -> Option<Keystroke> {
    let os = cx.platform_info().os;
    crate::prefs::get(cx)
        .target_keys
        .iter()
        .find(|k| k.project == project.0 && k.target == target)
        .and_then(|k| Keystroke::parse_with_os(&k.keys, os).ok())
}

/// Sets, moves (a rename) or clears a target's key.
fn set_key(project: ProjectId, original: Option<&str>, name: Option<&str>, key: Option<&Keystroke>, cx: &mut App) {
    let os = cx.platform_info().os;
    crate::prefs::update(cx, |prefs| {
        prefs.target_keys.retain(|k| !(k.project == project.0 && (Some(k.target.as_str()) == original || Some(k.target.as_str()) == name)));
        if let (Some(name), Some(key)) = (name, key) {
            prefs.target_keys.push(TargetKey { project: project.0, target: name.to_owned(), keys: key.unparse(os) });
        }
    });
    bind_keys(cx);
}

/// The host's script preferences: the default targets and every target's
/// flags.
pub fn script_prefs(app: &Entity<AppState>, cx: &App) -> ScriptPrefs {
    app.read(cx).state().threads_state.prefs.scripts.clone()
}

/// Changes the host's script preferences.
pub fn set_scripts(app: &Entity<AppState>, cx: &mut App, edit: impl FnOnce(&mut ScriptPrefs)) {
    let mut prefs = app.read(cx).state().threads_state.prefs.clone();
    let before = prefs.scripts.clone();
    edit(&mut prefs.scripts);
    if prefs.scripts != before {
        app.update(cx, |app, cx| app.call(Command::Threads(ThreadsCommand::SetPrefs(Box::new(prefs))), cx)).detach();
    }
}

/// Deletes a target and its key.
pub fn delete(app: &Entity<AppState>, project: ProjectId, name: &str, cx: &mut App) {
    let name = name.to_owned();
    set_key(project, Some(&name), None, None, cx);
    let gone = name.clone();
    set_scripts(app, cx, |s| s.flags.retain(|f| !(f.project == Some(project) && f.target == gone)));
    super::settings::update_now(app, project, cx, move |_, config| config.targets.retain(|t| t.name != name));
}

/// Deletes one of the environment's default targets.
pub fn delete_default(app: &Entity<AppState>, name: &str, cx: &mut App) {
    let name = name.to_owned();
    set_scripts(app, cx, |s| {
        s.defaults.retain(|t| t.name != name);
        s.flags.retain(|f| !(f.project.is_none() && f.target == name));
    });
}

/// The project starts its own list from the defaults (and their flags).
pub fn customize(app: &Entity<AppState>, project: ProjectId, cx: &mut App) {
    let scripts = script_prefs(app, cx);
    let defaults = scripts.defaults.clone();
    set_scripts(app, cx, |s| {
        if !s.own.contains(&project) {
            s.own.push(project);
        }
        for flags in scripts.flags.iter().filter(|f| f.project.is_none()) {
            s.set_flags(TargetFlags { project: Some(project), ..flags.clone() });
        }
    });
    super::settings::update_now(app, project, cx, move |_, config| config.targets = defaults);
}

/// The project drops its own list and runs the defaults again.
pub fn reset_to_defaults(app: &Entity<AppState>, project: ProjectId, cx: &mut App) {
    set_scripts(app, cx, |s| s.reset(project));
    super::settings::update_now(app, project, cx, |_, config| config.targets.clear());
}

/// Opens the editor on `target`, or on a new one.
pub fn open_editor(app: &Entity<AppState>, project: ProjectId, target: Option<ProjectTarget>, window: &mut Window, cx: &mut App) {
    open_editor_in(app, project, false, target, window, cx);
}

/// [`open_editor`] for one of the environment's default targets (`defaults`)
/// or one of `project`'s own.
pub fn open_editor_in(app: &Entity<AppState>, project: ProjectId, defaults: bool, target: Option<ProjectTarget>, window: &mut Window, cx: &mut App) {
    let editing = target.as_ref().map(|t| t.name.clone());
    let editor = cx.new(|cx| ScriptEditor::new(app.clone(), project, defaults, target, window, cx));
    let focus = editor.read(cx).name.clone();
    window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
    window.open_dialog(cx, move |dialog, _, _| {
        let (save, delete) = (editor.clone(), editor.clone());
        dialog
            .title(match (&editing, defaults) {
                (Some(name), _) => format!("Edit “{name}”"),
                (None, true) => "Add default run target".to_owned(),
                (None, false) => "Add run target".to_owned(),
            })
            .w(px(560.))
            .child(editor.clone())
            .footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .when(editing.is_some(), |el| {
                        el.child(Button::new("script-delete").danger().label("Delete").on_click(move |_, window, cx| {
                            delete.update(cx, |editor, cx| editor.delete(cx));
                            window.close_dialog(cx);
                        }))
                    })
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .gap_2()
                            .child(DialogClose::new().child(Button::new("script-cancel").outline().label("Cancel")))
                            .child(
                                DialogAction::new()
                                    .child(Button::new("script-save").primary().label(if editing.is_some() { "Save" } else { "Add" })),
                            ),
                    ),
            )
            .on_ok(move |_, _, cx| save.update(cx, |editor, cx| editor.save(cx)))
    });
}

/// The Test button's state.
enum Trial {
    Idle,
    /// The task is kept so the test isn't dropped.
    Running { _task: Task<()> },
    Done(TriedCommand),
    Failed(String),
}

/// What is wrong with the form, field by field.
#[derive(Debug, Default, PartialEq)]
struct Problems {
    name: Option<String>,
    command: Option<String>,
    key: Option<String>,
}

impl Problems {
    fn any(&self) -> bool {
        self.name.is_some() || self.command.is_some() || self.key.is_some()
    }
}

pub struct ScriptEditor {
    app: Entity<AppState>,
    project: ProjectId,
    /// Edits one of the environment's default targets.
    defaults: bool,
    flags: TargetFlags,
    /// The target's name before this edit; `None` adds one.
    original: Option<String>,
    name: Entity<InputState>,
    command: Entity<InputState>,
    url: Entity<InputState>,
    kind: TargetKind,
    key: Option<Keystroke>,
    key_focus: FocusHandle,
    trial: Trial,
    /// Save was pressed: problems show from now on.
    attempted: bool,
    _subscriptions: Vec<Subscription>,
}

impl ScriptEditor {
    fn new(app: Entity<AppState>, project: ProjectId, defaults: bool, target: Option<ProjectTarget>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let original = target.as_ref().map(|t| t.name.clone());
        let owner = (!defaults).then_some(project);
        let flags = original.as_deref().map(|n| script_prefs(&app, cx).flags_in(owner, n)).unwrap_or_default();
        let target = target.unwrap_or_default();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Dev").default_value(target.name.clone()));
        let command =
            cx.new(|cx| InputState::new(window, cx).placeholder("npm run dev -- --port $PORT").default_value(target.command.clone()));
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("http://localhost:$PORT").default_value(target.url.clone()));
        let key = original.as_deref().and_then(|n| key_of(project, n, cx));
        let key_focus = cx.focus_handle();
        let notify = |this: &mut Self, _: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Change) {
                // A changed command's last test no longer says anything.
                if !matches!(this.trial, Trial::Running { .. }) {
                    this.trial = Trial::Idle;
                }
                cx.notify();
            }
        };
        let (focus, this) = (key_focus.clone(), cx.weak_entity());
        let subscriptions = vec![
            cx.subscribe(&name, notify),
            cx.subscribe(&command, notify),
            // While the key field has focus, keys are recorded, not run
            // (before any binding sees them).
            cx.intercept_keystrokes(move |event, window, cx| {
                if focus.is_focused(window) && records(&event.keystroke) {
                    cx.stop_propagation();
                    let stroke = event.keystroke.clone();
                    let _ = this.update(cx, |this, cx| this.record(&stroke, cx));
                }
            }),
        ];
        Self {
            app,
            project,
            defaults,
            flags,
            original,
            name,
            command,
            url,
            kind: target.kind,
            key,
            key_focus,
            trial: Trial::Idle,
            attempted: false,
            _subscriptions: subscriptions,
        }
    }

    fn target(&self, cx: &App) -> ProjectTarget {
        ProjectTarget {
            name: self.name.read(cx).value().trim().to_owned(),
            command: self.command.read(cx).value().trim().to_owned(),
            kind: self.kind,
            url: self.url.read(cx).value().trim().to_owned(),
        }
    }

    fn problems(&self, cx: &App) -> Problems {
        let target = self.target(cx);
        let list = if self.defaults {
            script_prefs(&self.app, cx).defaults
        } else {
            super::settings::config_of(&self.app, self.project, cx).map(|c| c.targets).unwrap_or_default()
        };
        let others: Vec<String> = list.into_iter().map(|t| t.name).filter(|n| Some(n) != self.original.as_ref()).collect();
        Problems {
            name: name_problem(&target.name, &others),
            command: target.command.is_empty().then(|| "Enter the command to run.".to_owned()),
            key: self.key.as_ref().and_then(|key| self.key_problem(key, cx)),
        }
    }

    /// Why a key can't run this target: no modifier, or it does something
    /// else already.
    fn key_problem(&self, key: &Keystroke, cx: &App) -> Option<String> {
        let shown = Kbd::format(key);
        if !key.modifiers.modified() && !is_function_key(&key.key) {
            return Some("Add Ctrl, Alt or Cmd, so typing doesn’t run it.".to_owned());
        }
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let ours = self.original.as_deref();
        let clash = keymap.bindings().filter(|b| matches!(b.keystrokes(), [k] if k.inner().modifiers == key.modifiers && k.inner().key == key.key)).find_map(|b| {
            let action = b.action();
            if let Some(run) = action.as_any().downcast_ref::<RunProjectTarget>() {
                // Another project's target may share the key.
                return (run.project == self.project.0 && Some(run.name.as_str()) != ours).then(|| format!("“{}”", run.name));
            }
            Some(format!("“{}”", action_words(action.name())))
        })?;
        Some(format!("{shown} already runs {clash}."))
    }

    /// Saves the target; `false` keeps the dialog open on its problems.
    fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let problems = self.problems(cx);
        if problems.any() {
            self.attempted = true;
            cx.notify();
            return false;
        }
        let target = self.target(cx);
        let original = self.original.clone();
        set_key(self.project, original.as_deref(), Some(&target.name), self.key.as_ref(), cx);
        let owner = (!self.defaults).then_some(self.project);
        let flags = TargetFlags { project: owner, target: target.name.clone(), ..self.flags.clone() };
        let (defaults, renamed) = (self.defaults, original.clone());
        let default_target = target.clone();
        set_scripts(&self.app, cx, move |s| {
            if let Some(old) = &renamed {
                s.flags.retain(|f| !(f.project == owner && &f.target == old));
            }
            s.set_flags(flags);
            if defaults {
                match renamed.and_then(|o| s.defaults.iter().position(|t| t.name == o)) {
                    Some(ix) => s.defaults[ix] = default_target,
                    None => s.defaults.push(default_target),
                }
            }
        });
        if !self.defaults {
            super::settings::update_now(&self.app, self.project, cx, move |_, config| {
                match original.and_then(|o| config.targets.iter().position(|t| t.name == o)) {
                    Some(ix) => config.targets[ix] = target,
                    None => config.targets.push(target),
                }
            });
        }
        true
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        match (self.original.clone(), self.defaults) {
            (Some(name), true) => delete_default(&self.app, &name, cx),
            (Some(name), false) => delete(&self.app, self.project, &name, cx),
            (None, _) => {}
        }
    }

    fn test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let command = self.target(cx).command;
        if command.is_empty() {
            self.attempted = true;
            cx.notify();
            return;
        }
        let call = self.app.update(cx, |app, cx| app.call(Command::Workspace(WorkspaceCommand::TryCommand { project: self.project, command }), cx));
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |this, cx| {
                this.trial = match result {
                    Ok(Reply::Workspace(WorkspaceReply::Tried(tried))) => Trial::Done(*tried),
                    Ok(_) => Trial::Failed("Orbit didn’t expect that answer.".into()),
                    Err(message) => Trial::Failed(message),
                };
                cx.notify();
            });
        });
        self.trial = Trial::Running { _task: task };
        cx.notify();
    }

    /// A key pressed in the shortcut field: the shortcut, or Backspace to
    /// clear it.
    fn record(&mut self, stroke: &Keystroke, cx: &mut Context<Self>) {
        if stroke.is_modifier_key() {
            return;
        }
        let plain = !stroke.modifiers.modified();
        self.key = if plain && matches!(stroke.key.as_str(), "backspace" | "delete") {
            None
        } else {
            Some(Keystroke { modifiers: stroke.modifiers, key: stroke.key.clone(), key_char: None })
        };
        cx.notify();
    }

    fn render_trial(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let (status, color, output) = match &self.trial {
            Trial::Idle => return None,
            Trial::Running { .. } => (format!("Running for up to {TRY_SECONDS} s…"), theme.muted_foreground, None),
            Trial::Failed(message) => (message.clone(), theme.danger, None),
            Trial::Done(tried) => {
                let secs = format!("{:.1} s", tried.ms as f64 / 1000.0);
                let (status, color) = match tried.code {
                    _ if tried.still_running => {
                        (format!("Still running after {TRY_SECONDS} s, so it was stopped: it starts."), theme.success)
                    }
                    Some(0) => (format!("Finished in {secs}, exit 0."), theme.success),
                    Some(code) => (format!("Failed in {secs}, exit {code}."), theme.danger),
                    None => (format!("Ended by a signal after {secs}."), theme.danger),
                };
                (status, color, Some(tried.output.clone()).filter(|o| !o.is_empty()))
            }
        };
        Some(
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(color).child(status))
                .when_some(output, |el, output| {
                    el.child(
                        div()
                            .id("script-test-output")
                            .max_h(px(140.))
                            .overflow_y_scroll()
                            .p_2()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .whitespace_normal()
                            .child(output),
                    )
                })
                .into_any_element(),
        )
    }
}

impl Render for ScriptEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let problems = self.problems(cx);
        // A key's clash shows at once; the rest once Save was pressed.
        let shown = |problem: Option<String>, always: bool| problem.filter(|_| always || self.attempted);
        let field = |label: &'static str, input: AnyElement, help: Option<&'static str>, problem: Option<String>| {
            v_flex()
                .gap_1()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
                .child(input)
                .map(|el| match (problem, help) {
                    (Some(problem), _) => el.child(div().text_xs().text_color(theme.danger).child(problem)),
                    (None, Some(help)) => el.child(div().text_xs().text_color(theme.muted_foreground).child(help)),
                    (None, None) => el,
                })
        };
        let this = cx.weak_entity();
        let kind = self.kind;
        let icon_button = Button::new("script-icon")
            .outline()
            .small()
            .icon(kind_icon(kind))
            .label(kind.label())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for k in TargetKind::ALL {
                    let this = this.clone();
                    menu = menu.item(PopupMenuItem::new(k.label()).icon(kind_icon(k)).checked(kind == k).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.kind = k;
                            cx.notify();
                        });
                    }));
                }
                menu
            });
        let testing = matches!(self.trial, Trial::Running { .. });
        let command_row = h_flex()
            .gap_2()
            .child(div().flex_1().font_family(theme.mono_font_family.clone()).child(Input::new(&self.command)))
            .child(
                Button::new("script-test")
                    .outline()
                    .icon(IconName::Play)
                    .label("Test")
                    .loading(testing)
                    .disabled(testing)
                    .tooltip(format!("Runs it once in the project’s folder, for up to {TRY_SECONDS} s"))
                    .on_click(cx.listener(|this, _, window, cx| this.test(window, cx))),
            );
        let recording = self.key_focus.is_focused(window);
        let key_box = h_flex()
            .id("script-key")
            .track_focus(&self.key_focus)
            .tab_index(0)
            .h_8()
            .min_w(px(200.))
            .px_2()
            .gap_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(if recording { theme.ring } else { theme.input })
            .bg(theme.background)
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| {
                this.key_focus.focus(window, cx);
                cx.notify();
            }))
            .map(|el| match &self.key {
                Some(key) => el.child(Kbd::new(key.clone())),
                None => el.child(div().text_sm().text_color(theme.muted_foreground).child(if recording { "Press the keys…" } else { "None" })),
            });
        let key_row = h_flex().gap_2().child(key_box).when(self.key.is_some(), |el| {
            el.child(Button::new("script-key-clear").ghost().small().label("Clear").on_click(cx.listener(|this, _, _, cx| {
                this.key = None;
                cx.notify();
            })))
        });
        v_flex()
            .gap_4()
            .child(field("Name", Input::new(&self.name).into_any_element(), None, shown(problems.name, false)))
            .child(field("Icon", h_flex().child(icon_button).into_any_element(), None, None))
            .child(
                v_flex()
                    .gap_2()
                    .child(field(
                        "Command",
                        command_row.into_any_element(),
                        Some("Runs through your shell in the thread’s folder, with PORT and the project’s environment."),
                        shown(problems.command, false),
                    ))
                    .children(self.render_trial(cx)),
            )
            .child(field(
                "Address",
                Input::new(&self.url).into_any_element(),
                Some("Optional. Offered to the preview browser; addresses the command prints are found too."),
                None,
            ))
            .child(field(
                "When its thread settles",
                v_flex()
                    .gap_1p5()
                    .child(
                        Checkbox::new("script-run-on-settle")
                            .label("Run it (in a worktree only, one at a time)")
                            .checked(self.flags.run_on_settle)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.flags.run_on_settle = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("script-stop-on-settle")
                            .label("Stop it, and what it started")
                            .checked(self.flags.stop_on_settle)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.flags.stop_on_settle = *checked;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
                Some("A run on settle closes its terminal when it succeeds and keeps it open when it fails."),
                None,
            ))
            .child(field(
                "Preview",
                Checkbox::new("script-open-preview")
                    .label("Open the preview browser at its address when it starts")
                    .checked(self.flags.open_preview)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.flags.open_preview = *checked;
                        cx.notify();
                    }))
                    .into_any_element(),
                None,
                None,
            ))
            .child(field(
                "Shortcut",
                key_row.into_any_element(),
                Some("Runs it in the thread in front. Click, then press the keys; Backspace clears. In keybindings.json, script.<name>.run (lowercase, dashes for spaces) runs a target of that name in any project."),
                shown(problems.key, true),
            ))
    }
}

/// Keys the recorder takes: not Tab (focus moves on) nor Escape (the
/// dialog closes), without modifiers.
fn records(stroke: &Keystroke) -> bool {
    stroke.modifiers.modified() || !matches!(stroke.key.as_str(), "tab" | "escape")
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f').is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// Why a name can't be used: empty, the setup run's, or another target's.
fn name_problem(name: &str, others: &[String]) -> Option<String> {
    if name.is_empty() {
        return Some("Enter a name.".to_owned());
    }
    if name.eq_ignore_ascii_case(SETUP_TARGET) {
        return Some(format!("“{SETUP_TARGET}” is the name of a worktree’s setup run."));
    }
    others.iter().any(|o| o.eq_ignore_ascii_case(name)).then(|| format!("Another run target is called “{name}”."))
}

/// An action's name in words: `orbit::NewThread` is "New thread".
fn action_words(name: &str) -> String {
    let name = name.rsplit("::").next().unwrap_or(name);
    let mut words = String::new();
    for (ix, c) in name.chars().enumerate() {
        if c.is_uppercase() && ix > 0 {
            words.push(' ');
            words.extend(c.to_lowercase());
        } else {
            words.push(c);
        }
    }
    words
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` attribute would shadow the built-in one.
    use super::{action_words, is_function_key, name_problem, records};
    use gpui_kit::{Keystroke, OperatingSystem};

    #[test]
    fn names_are_checked_against_the_setup_run_and_the_other_targets() {
        let others = vec!["Dev".to_owned(), "Test".to_owned()];
        assert_eq!(name_problem("", &others).as_deref(), Some("Enter a name."));
        assert!(name_problem("dev", &others).unwrap().contains("Another run target"));
        assert!(name_problem("worktree setup", &others).unwrap().contains("setup run"));
        assert_eq!(name_problem("Lint", &others), None);
    }

    #[test]
    fn script_commands_name_targets_by_id() {
        use super::{command_script_id, script_id};
        assert_eq!(script_id("Dev server"), "dev-server");
        assert_eq!(script_id("  Test:unit (fast) "), "test-unit-fast");
        assert_eq!(command_script_id("script.dev-server.run"), Some("dev-server"));
        assert_eq!(command_script_id("script.Dev.run"), None, "ids are lowercase");
        assert_eq!(command_script_id("script..run"), None);
        assert_eq!(command_script_id("orbit::NewThread"), None);
    }

    #[test]
    fn action_names_read_as_words() {
        assert_eq!(action_words("orbit::NewThread"), "New thread");
        assert_eq!(action_words("Copy"), "Copy");
    }

    #[test]
    fn the_recorder_lets_focus_and_dismissal_keys_through() {
        let parse = |s: &str| Keystroke::parse_with_os(s, OperatingSystem::Linux).unwrap();
        assert!(!records(&parse("tab")));
        assert!(!records(&parse("escape")));
        assert!(records(&parse("ctrl-tab")));
        assert!(records(&parse("ctrl-shift-d")));
        assert!(is_function_key("f5") && !is_function_key("f") && !is_function_key("a"));
    }
}
