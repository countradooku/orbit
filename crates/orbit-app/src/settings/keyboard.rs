//! Settings › Keyboard: every command with the keys that run it now, read
//! from the live keymap, and editable.
//!
//! Clicking a key records new keys for that binding: the next keystroke
//! (with its modifiers) replaces it, and Escape keeps the old one. "Add
//! binding" picks a command and records keys for it. Changes go into the
//! user's bindings file (`crate::keymap`), which reloads at once. Keys
//! the file gave a command carry their own reset (back to the default they
//! replaced, or gone when they were added); a row whose command the file
//! changes in other ways too (keys removed, several changed) also has a
//! reset for the whole command. Keys that another command also has in the
//! same context are flagged. Each row's menu changes where a binding
//! applies (its `when` clause, checked before it is saved) or unassigns it,
//! leaving the keys free.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::SubmitKey;

use super::kit::{SettingField, SettingGroup, SettingItem, SettingPage};
use super::{get, nav};
use crate::actions::{OpenKeybindings, platform};
use crate::assets::Lucide;
use crate::keymap::{self, LiveBinding};

/// Commands by group, with their names in words. Commands bound elsewhere
/// (the terminal, dictation, plugins) follow under their own groups.
const COMMANDS: &[(&str, &[(&str, &str)])] = &[
    (
        "Go to",
        &[
            ("OpenPalette", "Search threads and commands"),
            ("SearchContents", "Search project contents"),
            ("SearchInFiles", "Find in files"),
            ("NewThread", "New thread"),
            ("NewThreadHere", "New thread in this project"),
            ("NewThreadWithoutProject", "New thread without a project"),
            ("GoInbox", "Inbox"),
            ("NextAttention", "Next thread that needs you"),
            ("GoFleet", "Fleet"),
            ("GoAutomations", "Automations"),
            ("NextThread", "Next thread"),
            ("PreviousThread", "Previous thread"),
            ("GoBack", "Back"),
            ("GoForward", "Forward"),
            ("OpenSettings", "Settings"),
            ("AddProject", "Add project"),
        ],
    ),
    (
        "Thread",
        &[
            ("FocusComposer", "Focus the composer"),
            ("SendAlternate", "Queue or steer instead of sending"),
            ("StopTurn", "Stop the running turn"),
            ("ToggleReview", "Review changes"),
            ("OpenInEditor", "Open in editor"),
            ("ToggleTerminal", "Terminal"),
            ("RenameThread", "Rename"),
            ("SettleThread", "Settle"),
            ("PinThread", "Pin or unpin"),
            ("CopyThreadReference", "Copy thread or pull request link"),
            ("OpenBeside", "Open beside, as a tile"),
            ("UndoLast", "Undo the last settle, snooze or archive"),
            ("CopyReference", "Copy the pull request’s or thread’s link"),
            ("CopyPullRequestNumber", "Copy the pull request’s number"),
            ("ToggleRightPanel", "Hide or show the right panel"),
            ("NewRightTab", "New tab in the right panel"),
            ("CloseRightTab", "Close the right panel’s tab"),
            ("ToggleThreadDetails", "Thread details"),
            ("ToggleBrowser", "Preview"),
        ],
    ),
    (
        "New thread (Home’s composer)",
        &[
            ("CycleWorkspacePlace", "Current checkout or new worktree"),
            ("UsePreviousWorktree", "Use the previous worktree"),
            ("PickBaseBranch", "Pick the new worktree’s branch"),
            ("CycleHost", "Run on the next host"),
        ],
    ),
    (
        "Inbox",
        &[
            ("DeckNext", "Next card"),
            ("DeckPrevious", "Previous card"),
            ("DeckApprove", "Allow, or take the recommended answer"),
            ("DeckApproveAllOfKind", "Allow every request of the same kind"),
            ("DeckDeny", "Deny"),
            ("DeckReply", "Reply"),
            ("DeckSnooze", "Snooze for an hour"),
            ("DeckSettle", "Settle"),
            ("DeckOpen", "Open the thread"),
        ],
    ),
    (
        "Fleet",
        &[
            ("FleetNext", "Next row"),
            ("FleetPrevious", "Previous row"),
            ("FleetOpen", "Open the row’s thread"),
        ],
    ),
    (
        "Tiles",
        &[
            ("FocusTileLeft", "Focus the tile to the left"),
            ("FocusTileRight", "Focus the tile to the right"),
            ("FocusTileUp", "Focus the tile above"),
            ("FocusTileDown", "Focus the tile below"),
            ("MaximizeTile", "Maximize or restore the tile"),
            ("CloseTile", "Close the tile"),
        ],
    ),
    (
        "Sidebar",
        &[
            ("ToggleSidebar", "Show or hide the sidebar"),
            ("ResetSidebarWidth", "Reset sidebar width"),
            ("ReopenClosedView", "Reopen a closed tile"),
            ("NextRow", "Next row"),
            ("PreviousRow", "Previous row"),
            ("ShowRowMenu", "The row’s menu"),
            ("ClearSelection", "Clear the selection"),
        ],
    ),
    (
        "View",
        &[
            ("ShowShortcuts", "Keyboard shortcuts"),
            ("FocusNextRegion", "Next area: sidebar, timeline, composer, panels"),
            ("FocusPreviousRegion", "Previous area"),
            ("ActivateRow", "Open or expand the focused row"),
            ("ChangeTheme", "Change theme"),
            ("CycleAppearance", "Cycle appearance: system, light, dark"),
            ("ToggleThemeEditor", "Theme editor"),
            ("FocusSettingsSearch", "Search settings"),
            ("CloseSettings", "Close settings"),
            ("ZoomIn", "Zoom in"),
            ("ZoomOut", "Zoom out"),
            ("ResetZoom", "Actual size"),
            ("MinimizeWindow", "Minimize the window"),
            ("ZoomWindow", "Zoom the window"),
            ("ToggleFullScreen", "Full screen"),
            ("InstallCli", "Install the orbit command"),
            ("UninstallCli", "Remove the orbit command"),
            ("Quit", "Quit"),
            ("QuitShortcut", "Quit (the shortcut’s gesture)"),
            ("HideApp", "Hide Orbit"),
            ("HideOthers", "Hide other apps"),
            ("ShowAll", "Show all apps"),
            ("BringAllToFront", "Bring all windows to the front"),
        ],
    ),
];

/// Namespaces whose commands are listed: Orbit's own, the terminal's and
/// dictation's (plugins and run targets have their own pages).
const NAMESPACES: &[(&str, &str)] = &[("orbit", "Other commands"), ("terminal", "Terminal"), ("voice", "Dictation"), ("orbit_usage", "Usage page")];

/// What the page remembers between frames.
struct Model {
    query: String,
    recording: Option<Recording>,
    /// Holds keyboard focus while recording, so keys reach the recorder.
    focus: FocusHandle,
    /// The last change that could not be saved, or what the file reported.
    problem: Option<String>,
    /// The binding whose `when` clause is being edited, and its field.
    editing_when: Option<EditingWhen>,
    _intercept: Subscription,
}

struct EditingWhen {
    command: SharedString,
    binding: LiveBinding,
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl Global for Model {}

#[derive(Clone, PartialEq)]
struct Recording {
    command: SharedString,
    /// The binding replaced; `None` adds one.
    old: Option<LiveBinding>,
    /// Started from Add binding: the recorder shows there, not on the row.
    from_toolbar: bool,
}

fn ensure_model(cx: &mut App) {
    if cx.has_global::<Model>() {
        return;
    }
    // While the recorder has focus, keys are recorded before any binding
    // sees them (else Ctrl+N would make a thread instead).
    let _intercept = cx.intercept_keystrokes(|event, window, cx| {
        let Some(model) = cx.try_global::<Model>() else { return };
        if model.recording.is_none() || !model.focus.is_focused(window) {
            return;
        }
        let stroke = &event.keystroke;
        let plain = !stroke.modifiers.modified();
        if plain && stroke.key == "tab" {
            // Focus moves on; nothing is recorded.
            cx.global_mut::<Model>().recording = None;
            return;
        }
        cx.stop_propagation();
        if stroke.is_modifier_key() {
            return;
        }
        if plain && stroke.key == "escape" {
            cx.global_mut::<Model>().recording = None;
            cx.refresh_windows();
            return;
        }
        let keys = keymap::keys_text(stroke);
        record(keys, cx);
    });
    cx.set_global(Model { query: String::new(), recording: None, focus: cx.focus_handle(), problem: None, editing_when: None, _intercept });
}

/// Makes sure a row Settings is about to open on this page shows: the
/// page's filter would hide it.
pub(super) fn reveal(target: &str, cx: &mut App) {
    if super::search::page_of(target) == nav::KEYBOARD && target.matches('/').count() >= 2 && cx.has_global::<Model>() {
        cx.global_mut::<Model>().query.clear();
    }
}

/// Saves the recorded keys.
fn record(keys: String, cx: &mut App) {
    let Some(recording) = cx.global_mut::<Model>().recording.take() else { return };
    let result = match &recording.old {
        Some(old) if old.keys == keys => Ok(keymap::last_report(cx)),
        Some(old) => keymap::rebind(&recording.command, old, &keys, cx),
        None => keymap::add_binding(&recording.command, &keys, cx),
    };
    let problem = match result {
        Ok(report) => report.problems.first().cloned(),
        Err(message) => Some(message),
    };
    cx.global_mut::<Model>().problem = problem;
    cx.refresh_windows();
}

fn start_recording(command: SharedString, old: Option<LiveBinding>, from_toolbar: bool, window: &mut Window, cx: &mut App) {
    let model = cx.global_mut::<Model>();
    model.recording = Some(Recording { command, old, from_toolbar });
    model.problem = None;
    let focus = model.focus.clone();
    focus.focus(window, cx);
    cx.refresh_windows();
}

/// Opens the `when` field under a binding's row, with its clause.
/// What a "where it applies" clause can name.
const WHEN_HELP: &str = "Contexts: Workspace, Thread, Composer, Terminal, Input, Usage. States: turnRunning, terminalOpen, \
                         previewOpen, filesOpen, composerEmpty. Join them with &&, || and !.";

fn edit_when(command: SharedString, binding: LiveBinding, window: &mut Window, cx: &mut App) {
    let current = binding.when.clone().unwrap_or_default();
    let input = cx.new(|cx| {
        InputState::new(window, cx).placeholder("Everywhere, or e.g. Thread && !Terminal").default_value(current)
    });
    let _subscription = window.subscribe(&input, cx, |input, event: &InputEvent, window, cx| {
        if let InputEvent::PressEnter { .. } = event {
            let when = input.read(cx).value().to_string();
            save_when(&when, window, cx);
        }
    });
    input.update(cx, |input, cx| input.focus(window, cx));
    let model = cx.global_mut::<Model>();
    model.problem = None;
    model.editing_when = Some(EditingWhen { command, binding, input, _subscription });
    cx.refresh_windows();
}

/// Saves the edited `when` clause; a clause that is refused keeps the field
/// open with the reason under it.
fn save_when(when: &str, window: &mut Window, cx: &mut App) {
    let Some(editing) = cx.global::<Model>().editing_when.as_ref() else { return };
    let (command, binding) = (editing.command.clone(), editing.binding.clone());
    let when = Some(when.trim()).filter(|w| !w.is_empty());
    match keymap::set_when(&command, &binding, when, cx) {
        Ok(report) => {
            let model = cx.global_mut::<Model>();
            model.editing_when = None;
            model.problem = report.problems.first().cloned();
            model.focus.clone().focus(window, cx);
        }
        Err(message) => cx.global_mut::<Model>().problem = Some(message),
    }
    cx.refresh_windows();
}

fn cancel_when(window: &mut Window, cx: &mut App) {
    let model = cx.global_mut::<Model>();
    model.editing_when = None;
    model.problem = None;
    model.focus.clone().focus(window, cx);
    cx.refresh_windows();
}

/// A binding's `when` in words for its menu: "everywhere" or the clause.
fn where_words(binding: &LiveBinding) -> String {
    match &binding.when {
        Some(when) => format!("only where {when}"),
        None => "everywhere".to_owned(),
    }
}

/// A command's name in words: `orbit::NewThread` is "New thread".
fn label(command: &str) -> String {
    if let Some(id) = crate::project::scripts::command_script_id(command) {
        return format!("Run the project’s {id} target");
    }
    let short = command.rsplit("::").next().unwrap_or(command);
    if let Some(label) = COMMANDS.iter().flat_map(|(_, list)| list.iter()).find(|(name, _)| *name == short).map(|(_, l)| *l) {
        return label.to_owned();
    }
    let mut words = String::new();
    for (ix, c) in short.chars().enumerate() {
        if c.is_uppercase() && ix > 0 {
            words.push(' ');
            words.extend(c.to_lowercase());
        } else {
            words.push(c);
        }
    }
    words
}

/// The commands listed, grouped: Orbit's in [`COMMANDS`] order, then the
/// others bound now, by namespace.
fn listed(live: &[LiveBinding]) -> Vec<(&'static str, Vec<SharedString>)> {
    let mut groups: Vec<(&'static str, Vec<SharedString>)> = COMMANDS
        .iter()
        .map(|(group, list)| (*group, list.iter().map(|(name, _)| SharedString::from(format!("orbit::{name}"))).collect()))
        .collect();
    let known: HashSet<SharedString> = groups.iter().flat_map(|(_, list)| list.iter().cloned()).collect();
    for (namespace, group) in NAMESPACES {
        let prefix = format!("{namespace}::");
        let mut extra: Vec<SharedString> = Vec::new();
        for binding in live {
            if binding.action.starts_with(&prefix) && !known.contains(&binding.action) && !extra.contains(&binding.action) {
                extra.push(binding.action.clone());
            }
        }
        if !extra.is_empty() {
            groups.push((group, extra));
        }
    }
    // keybindings.json's `script.<id>.run` rules.
    let mut scripts: Vec<SharedString> = Vec::new();
    for binding in live {
        if binding.action.starts_with("script.") && !scripts.contains(&binding.action) {
            scripts.push(binding.action.clone());
        }
    }
    if !scripts.is_empty() {
        groups.push(("Project run targets", scripts));
    }
    groups
}

pub(super) fn page(cx: &mut App) -> SettingPage {
    ensure_model(cx);
    let live = keymap::live_bindings(cx);
    let clashes = keymap::conflicts(&live);
    let in_file: HashSet<String> = keymap::commands_in_file(cx).into_iter().collect();
    // "ctrl+k" finds what GPUI writes as ctrl-k.
    let query = cx.global::<Model>().query.to_lowercase().replace('+', "-");
    // The search and Add binding sit on the page, not in a card of their own.
    let mut groups = vec![
        SettingGroup::new()
            .bare()
            .item(SettingItem::render(|_, window, cx| toolbar(window, cx)).keywords(["add binding", "record", "shortcut"])),
    ];
    for (group, commands) in listed(&live) {
        let items = commands.into_iter().map(|command| {
            let bindings: Vec<(LiveBinding, Vec<SharedString>)> = live
                .iter()
                .zip(&clashes)
                .filter(|(b, _)| b.action == command)
                .map(|(b, c)| (b.clone(), c.clone()))
                .collect();
            let name = label(&command);
            let keys: Vec<String> = bindings.iter().map(|(b, _)| b.keys.clone()).collect();
            let shown = query.is_empty()
                || name.to_lowercase().contains(&query)
                || command.to_lowercase().contains(&query)
                || keys.iter().any(|k| k.contains(&query));
            let changed = in_file.contains(command.as_ref());
            let mut keywords = vec![SharedString::from("shortcut"), SharedString::from("keybinding"), command.clone()];
            keywords.extend(keys.into_iter().map(SharedString::from));
            SettingItem::new(name, binding_field(command.clone(), bindings, changed)).keywords(keywords).hidden(!shown)
        });
        groups.push(SettingGroup::new().title(group).dense().items(items));
    }
    groups.push(composer_keys());
    groups.push(file_section(cx));
    SettingPage::new(nav::KEYBOARD)
        .description(format!(
            "Click a shortcut to record new keys; Escape cancels. {} is the command key here.",
            super::mod_key()
        ))
        .resettable(false)
        .groups(groups)
}

struct ToolbarState {
    search: Entity<InputState>,
    picker: Entity<SelectState<SearchableVec<SharedString>>>,
    _subscriptions: Vec<Subscription>,
}

/// The page's search box and Add binding, with the recorder for a new
/// binding.
fn toolbar(window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let state = window.use_keyed_state("keyboard-toolbar", cx, |window, cx| {
        // The filter outlives the box (it is made again each time the page
        // shows), so the box starts with it.
        let query = cx.global::<Model>().query.clone();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts").default_value(query));
        let mut commands: Vec<SharedString> = COMMANDS
            .iter()
            .flat_map(|(_, list)| list.iter().map(|(name, _)| SharedString::from(format!("orbit::{name}"))))
            .collect();
        let mut others: Vec<SharedString> = cx
            .all_action_names()
            .iter()
            .filter(|name| NAMESPACES.iter().any(|(ns, _)| name.starts_with(&format!("{ns}::"))))
            .map(|name| SharedString::from(*name))
            .filter(|name| !commands.contains(name) && cx.build_action(name, None).is_ok())
            .collect();
        others.sort_by_key(|name| label(name).to_lowercase());
        commands.extend(others);
        let labels: Vec<SharedString> = commands.iter().map(|c| SharedString::from(label(c))).collect();
        let picker = cx.new(|cx| SelectState::new(SearchableVec::new(labels.clone()), None, window, cx).searchable(true));
        let names = commands.clone();
        let _subscriptions = vec![
            cx.subscribe(&search, |_, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().trim().to_owned();
                    cx.global_mut::<Model>().query = query;
                    cx.refresh_windows();
                }
            }),
            cx.subscribe_in(&picker, window, move |_, picker, event: &SelectEvent<SearchableVec<SharedString>>, window, cx| {
                let SelectEvent::Confirm(Some(picked)) = event else { return };
                if let Some(ix) = labels.iter().position(|l| l == picked) {
                    start_recording(names[ix].clone(), None, true, window, cx);
                }
                picker.update(cx, |picker, cx| picker.set_selected_index(None, window, cx));
            }),
        ];
        ToolbarState { search, picker, _subscriptions }
    });
    let (search, picker) = (state.read(cx).search.clone(), state.read(cx).picker.clone());
    // A filter cleared from elsewhere ([`reveal`]) shows in the box.
    let query = cx.global::<Model>().query.clone();
    if search.read(cx).value().trim() != query && !search.read(cx).presentation().focus_handle().is_focused(window) {
        search.update(cx, |search, cx| search.set_value(query, window, cx));
    }
    let model = cx.global::<Model>();
    let adding = model.recording.as_ref().filter(|r| r.from_toolbar).map(|r| r.command.clone());
    let recording = model.focus.is_focused(window);
    let problem = model.problem.clone();
    // Between recordings the recorder's focus rests here, inside the page,
    // so Escape and `/` keep working after keys were recorded.
    let resting = !(model.recording.is_some() && recording);
    let focus = model.focus.clone();
    let clear = search.clone();
    v_flex()
        .w_full()
        .gap_2()
        .when(resting, |el| el.track_focus(&focus))
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        // Escape clears a query first, as in Settings' own
                        // search; with none it leaves Settings.
                        .on_action(move |_: &Escape, window, cx| {
                            if clear.read(cx).value().is_empty() {
                                cx.propagate();
                            } else {
                                // Setting the text raises no change event.
                                clear.update(cx, |search, cx| search.set_value("", window, cx));
                                cx.global_mut::<Model>().query.clear();
                                cx.refresh_windows();
                            }
                        })
                        .child(
                            Input::new(&search)
                                .small()
                                .aria_label("Search shortcuts")
                                .prefix(Icon::new(IconName::Search).size_4().text_color(theme.muted_foreground))
                                .cleanable(true)
                                .w_full(),
                        ),
                )
                // A select takes the whole row unless its box is sized.
                .child(
                    div().flex_none().w(rems(14.)).child(
                        Select::new(&picker)
                            .small()
                            .menu_width(rems(20.))
                            .placeholder("Add binding…")
                            .search_placeholder("Find a command")
                            .accessibility_label("Add a binding for a command"),
                    ),
                ),
        )
        .when_some(adding.filter(|_| recording), |el, command| {
            el.child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().text_color(theme.muted_foreground).child(format!("New keys for {}:", label(&command))))
                    .child(recorder(&theme, cx)),
            )
        })
        .when_some(problem, |el, problem| el.child(div().text_xs().text_color(theme.warning).child(problem)))
        .into_any_element()
}

/// The chip keys are recorded into.
fn recorder(theme: &gpui_kit::component::Theme, cx: &App) -> Div {
    let focus = cx.global::<Model>().focus.clone();
    div()
        .track_focus(&focus)
        .px_2()
        .py_0p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.ring)
        .bg(theme.background)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child("Press keys… Escape cancels")
}

/// Keys as GPUI writes them (`ctrl-j`, strokes of a chord apart), as the
/// key chips spell them.
fn keys_words(keys: &str) -> String {
    keymap::strokes(keys).iter().map(Kbd::format).collect::<Vec<_>>().join(" ")
}

/// Whether a command's own reset adds nothing to its keys' resets: one
/// changed key, and resetting it takes out every rule the file has about
/// the command.
fn row_reset_redundant(bindings: &[(LiveBinding, Vec<SharedString>)], replaced: bool, rules: usize) -> bool {
    let changed = bindings.iter().filter(|(b, _)| b.user).count();
    changed == 1 && rules == if replaced { 2 } else { 1 }
}

/// A command's keys: one chip per binding, each one click from being
/// recorded again, the file's own with a reset beside them, and what they
/// clash with.
fn binding_field(command: SharedString, bindings: Vec<(LiveBinding, Vec<SharedString>)>, changed: bool) -> SettingField<SharedString> {
    let reset_command = command.clone();
    let (dirty_command, dirty_bindings) = (command.clone(), bindings.clone());
    SettingField::render(move |_, window, cx| {
        let theme = cx.theme().clone();
        let model = cx.global::<Model>();
        let focused = model.focus.is_focused(window);
        let recording = model.recording.clone().filter(|r| focused && r.command == command);
        let command_name = command.clone();
        let mut chips = h_flex().gap_1().flex_wrap().justify_end();
        for (ix, (binding, _)) in bindings.iter().enumerate() {
            if recording.as_ref().is_some_and(|r| r.old.as_ref() == Some(binding)) {
                chips = chips.child(recorder(&theme, cx));
                continue;
            }
            let (command, old) = (command.clone(), binding.clone());
            let tip = match &binding.when {
                Some(when) => format!("Change these keys (only where {when})"),
                None => "Change these keys".to_owned(),
            };
            let chip = h_flex()
                .id(("keys", ix))
                .gap_0p5()
                .px_1()
                .py_0p5()
                .rounded(theme.radius)
                .hover(|s| s.bg(theme.muted))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                .on_click(move |_, window, cx| start_recording(command.clone(), Some(old.clone()), false, window, cx))
                .children(binding.strokes.iter().map(|s| Kbd::new(s.clone()).into_any_element()));
            // Keys from the user's file reset on their own: back to the
            // default they took the place of, or gone when they were added.
            let reset = binding.user.then(|| {
                // The icon has no words of its own: its name says which keys
                // it acts on, for a screen reader.
                let keys = keys_words(&binding.keys);
                let (tip, name): (SharedString, SharedString) = match keymap::replaced_keys(&command_name, binding, cx) {
                    Some(old) => {
                        let old = keys_words(&old);
                        (format!("Reset to {old}").into(), format!("Reset {keys} to {old}").into())
                    }
                    None => ("Remove these keys: they aren’t a default".into(), format!("Remove {keys}").into()),
                };
                let (command, binding) = (command_name.clone(), binding.clone());
                Button::new(("reset-keys", ix))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(Lucide::Undo2))
                    .accessibility_label(name)
                    .tooltip(tip)
                    .on_click(move |_, window, cx| {
                        if let Err(message) = keymap::reset_binding(&command, &binding, cx) {
                            cx.global_mut::<Model>().problem = Some(message);
                        }
                        window.refresh();
                    })
            });
            chips = chips.child(h_flex().gap_0p5().child(chip).children(reset));
        }
        let adding_here = recording.as_ref().is_some_and(|r| r.old.is_none() && !r.from_toolbar);
        if adding_here {
            chips = chips.child(recorder(&theme, cx));
        } else if bindings.is_empty() {
            let command = command.clone();
            chips = chips.child(
                Button::new("bind")
                    .ghost()
                    .xsmall()
                    .label("Not bound")
                    .tooltip("Record keys for this command")
                    .on_click(move |_, window, cx| start_recording(command.clone(), None, false, window, cx)),
            );
        }
        // The row's menu: where each binding applies, and Unassign.
        if !bindings.is_empty() && recording.is_none() {
            let (command, bindings) = (command.clone(), bindings.clone());
            let several = bindings.len() > 1;
            chips = chips.child(
                Button::new("binding-menu")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Ellipsis)
                    .accessibility_label(format!("More for {}", label(&command)))
                    .dropdown_menu(move |mut menu, _, _| {
                        for (binding, _) in &bindings {
                            let (keys, it) = if several { (format!(" {}", keys_words(&binding.keys)), keys_words(&binding.keys)) } else { (String::new(), "it".to_owned()) };
                            let (c1, b1) = (command.clone(), binding.clone());
                            menu = menu.item(
                                PopupMenuItem::new(format!("Change where {it} applies ({})…", where_words(binding)))
                                    .on_click(move |_, window, cx| edit_when(c1.clone(), b1.clone(), window, cx)),
                            );
                            let (c2, b2) = (command.clone(), binding.clone());
                            menu = menu.item(PopupMenuItem::new(format!("Unassign{keys}")).on_click(move |_, window, cx| {
                                if let Err(message) = keymap::unassign(&c2, &b2, cx) {
                                    cx.global_mut::<Model>().problem = Some(message);
                                }
                                window.refresh();
                            }));
                        }
                        menu
                    }),
            );
        }
        let when_field = cx
            .global::<Model>()
            .editing_when
            .as_ref()
            .filter(|e| e.command == command)
            .map(|e| (e.input.clone(), keys_words(&e.binding.keys)));
        let clashes: Vec<String> = bindings
            .iter()
            .flat_map(|(_, with)| with.iter())
            .map(|other| label(other))
            .collect::<Vec<_>>()
            .into_iter()
            .fold(Vec::new(), |mut out, l| {
                if !out.contains(&l) {
                    out.push(l);
                }
                out
            });
        v_flex()
            .items_end()
            .gap_0p5()
            .child(chips)
            .when_some(when_field, |el, (input, keys)| {
                el.child(
                    h_flex()
                        .gap_1()
                        .text_xs()
                        .child(div().text_color(theme.muted_foreground).child(format!("{keys} applies where:")))
                        .child(
                            div()
                                .w(rems(16.))
                                .on_action(|_: &Escape, window, cx| cancel_when(window, cx))
                                .child(Input::new(&input).xsmall().aria_label("Where the keys apply")),
                        )
                        .child(Button::new("when-save").xsmall().primary().label("Save").on_click(move |_, window, cx| {
                            let when = input.read(cx).value().to_string();
                            save_when(&when, window, cx);
                        }))
                        .child(Button::new("when-cancel").xsmall().ghost().label("Cancel").on_click(|_, window, cx| cancel_when(window, cx))),
                )
                // The syntax, only while it is being written.
                .child(div().max_w(rems(28.)).text_xs().text_color(theme.muted_foreground).child(WHEN_HELP))
            })
            .when(!clashes.is_empty(), |el| {
                el.child(
                    h_flex()
                        .gap_1()
                        .text_xs()
                        .text_color(theme.warning)
                        .child(Icon::new(IconName::TriangleAlert).size_3())
                        .child(format!("Conflicts with {}", clashes.join(", "))),
                )
            })
    })
    .on_reset(
        // A command whose one changed key has its own reset needs no
        // second one for the row.
        move |cx| {
            let replaced = dirty_bindings.iter().find(|(b, _)| b.user).is_some_and(|(b, _)| keymap::replaced_keys(&dirty_command, b, cx).is_some());
            changed && !row_reset_redundant(&dirty_bindings, replaced, keymap::rules_about(&dirty_command, cx))
        },
        move |window, cx| {
            let result = keymap::reset_command(&reset_command, cx);
            if let Err(message) = result {
                cx.global_mut::<Model>().problem = Some(message);
            }
            window.refresh();
        },
    )
}

fn key_chip(keys: &'static str) -> AnyElement {
    match Keystroke::parse(keys) {
        Ok(stroke) => Kbd::new(stroke).into_any_element(),
        Err(_) => div().child(keys).into_any_element(),
    }
}

/// The composer's keys follow Composer › Send with; they are not commands.
fn composer_keys() -> SettingGroup {
    let composer_key = |alternate: bool| {
        SettingField::render(move |_, _, cx| match (get(cx).composer.submit, alternate) {
            (SubmitKey::Enter | SubmitKey::ModEnterMultiline, false) => key_chip("enter"),
            (SubmitKey::Enter, true) | (SubmitKey::ModEnter, false) => key_chip(platform("cmd-enter", "ctrl-enter")),
            (SubmitKey::ModEnter | SubmitKey::ModEnterMultiline, true) => key_chip(platform("cmd-shift-enter", "ctrl-shift-enter")),
        })
    };
    SettingGroup::new().title("Composer").description("These follow Composer › Send with.").items([
        SettingItem::new("Send", composer_key(false)).keywords(["submit", "enter"]),
        SettingItem::new("Queue or steer instead", composer_key(true))
            .description("While an agent works, does the opposite of sending.")
            .keywords(["steer", "queue"]),
        SettingItem::new(
            "New line",
            SettingField::render(|_, _, cx| match get(cx).composer.submit {
                SubmitKey::Enter | SubmitKey::ModEnterMultiline => key_chip("shift-enter"),
                SubmitKey::ModEnter => key_chip("enter"),
            }),
        ),
    ])
}

fn file_section(cx: &App) -> SettingGroup {
    let report = keymap::last_report(cx);
    let problems = Rc::new(report.problems);
    SettingGroup::new()
        .title("Your bindings")
        .description(format!("Changes are saved as rules in {}, which override the defaults.", keymap::FILE_NAME))
        .items([
            SettingItem::new(
                "Bindings file",
                SettingField::render(|_, _, _| {
                    Button::new("edit-keybindings")
                        .outline()
                        .small()
                        .label("Edit…")
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenKeybindings), cx))
                }),
            )
            .description(match problems.len() {
                0 => "Every rule in it applies.".to_owned(),
                1 => "One rule doesn’t apply:".to_owned(),
                n => format!("{n} rules don’t apply:"),
            })
            .keywords(["keybindings.json", "json", "file"])
            .footer({
                let problems = problems.clone();
                move |_, cx| {
                    let theme = cx.theme();
                    v_flex()
                        .gap_0p5()
                        .text_xs()
                        .text_color(theme.warning)
                        .children(problems.iter().map(|p| div().child(p.clone())))
                }
            }),
        ])
}

#[cfg(test)]
mod tests {
    use super::{COMMANDS, keys_words, label, row_reset_redundant};
    use crate::keymap::LiveBinding;

    fn live(keys: &str, user: bool) -> (LiveBinding, Vec<gpui_kit::SharedString>) {
        let binding =
            LiveBinding { action: "orbit::GoInbox".into(), keys: keys.into(), strokes: Vec::new(), when: None, user };
        (binding, Vec::new())
    }

    #[test]
    fn a_row_keeps_its_reset_only_when_a_key_reset_falls_short() {
        // One default given new keys: the key's reset is the row's.
        assert!(row_reset_redundant(&[live("x", true)], true, 2));
        // One key added beside the default: the same.
        assert!(row_reset_redundant(&[live("ctrl-i", false), live("x", true)], false, 1));
        // A default removed as well, or two keys changed: the row resets all.
        assert!(!row_reset_redundant(&[live("x", true)], false, 2));
        assert!(!row_reset_redundant(&[live("x", true), live("y", true)], false, 2));
        // Only removed: no key to reset, the row does it.
        assert!(!row_reset_redundant(&[], false, 1));
    }

    #[test]
    fn replaced_keys_read_as_the_chips_spell_them() {
        assert_eq!(keys_words("ctrl-j"), gpui_kit::component::kbd::Kbd::format(&gpui_kit::Keystroke::parse("ctrl-j").unwrap()));
        assert_eq!(keys_words("a b").split(' ').count(), 2, "a chord keeps its strokes apart");
    }

    #[test]
    fn commands_read_as_words() {
        assert_eq!(label("orbit::ToggleSidebar"), "Show or hide the sidebar");
        assert_eq!(label("terminal::ScrollPageUp"), "Scroll page up");
        assert_eq!(label("voice::Dictate"), "Dictate");
        assert_eq!(label("script.dev-server.run"), "Run the project’s dev-server target");
    }

    #[test]
    fn every_listed_command_exists_and_is_listed_once() {
        let names: Vec<&str> = COMMANDS.iter().flat_map(|(_, list)| list.iter().map(|(n, _)| *n)).collect();
        for (ix, name) in names.iter().enumerate() {
            assert!(!names[ix + 1..].contains(name), "{name} twice");
        }
        // Every command Orbit binds by default has a row of its own.
        for binding in crate::actions::defaults() {
            let name = binding.action.name();
            let short = name.rsplit("::").next().unwrap();
            if matches!(short, "DeckPick" | "JumpToThread") {
                continue; // numbered keys, not one command
            }
            assert!(names.contains(&short), "{name} has no row");
        }
    }
}
