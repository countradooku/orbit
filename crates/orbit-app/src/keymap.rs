//! Key bindings: Orbit's defaults, then the user's `keybindings.json`.
//!
//! The file lives in the data folder. It is a JSON array (comments and
//! trailing commas allowed) of rules in the shape VS Code and T3 Code use:
//!
//! ```json
//! [
//!   // `mod` is Cmd on macOS and Ctrl elsewhere.
//!   { "key": "mod-shift-n", "command": "orbit::NewThread" },
//!   // A leading `-` removes a default; `null` silences a key.
//!   { "key": "mod-n", "command": "-orbit::NewThread" },
//!   { "key": "j", "command": "orbit::DeckNext", "when": "Deck && !Input" }
//! ]
//! ```
//!
//! Every rule is checked on its own: an unknown command, a key that does not
//! parse or a `when` naming a context that does not exist is reported, and
//! the other rules still apply. The defaults always stay: they live in the
//! app, under the file's rules, so a default added by an update applies
//! without the file being rewritten, and only what the user changed is in
//! it. The file is read at start, again as soon as it changes on disk
//! ([`watch`]), and whenever the window comes back to the front after it
//! changed (in case the folder can't be watched).
//!
//! Settings › Keyboard edits the same file ([`rebind`], [`add_binding`],
//! [`reset_binding`], [`reset_command`]): rules are added, rewritten in
//! place and removed as text, so the user's comments and the order of the
//! other rules stay as they were, and the keymap reloads at once. A default
//! given new keys is written as a pair, its `-command` removal right before
//! the new rule, which is how one binding can be reset on its own.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use gpui_kit::*;

use crate::actions::{self, expand_mod};

pub const FILE_NAME: &str = "keybindings.json";

/// Marks the bindings that came from the user's file, so a reload can take
/// exactly those out again.
const USER_META: KeyBindingMetaIndex = KeyBindingMetaIndex(0x0B17_0001);

/// Contexts a `when` clause may name: Orbit's own and GPUI Kit's. Any
/// context a built-in binding names is known too ([`registered_contexts`]),
/// so a view that adds keys of its own needs no entry here.
const KNOWN_CONTEXTS: &[&str] = &[
    "Workspace", "Thread", "Composer", "SettingsPage", "Terminal", "Deck", "Sidebar", "Tiles", "Palette",
    "Input", "List", "Diff", "Dialog", "Popover", "PopupMenu", "Command", "Root", "TextView", "Select",
    "Combobox", "Tree", "Sheet", "NumberInput", "TimeField", "ColorPicker", "Questionnaire", "SettingsHost",
    "GridLayout", "Carousel", "AppMenuBar", "FocusRow", "BrowserPage", "BrowserView", "Review", "FileViewer",
    "Automations", "Constellation", "FilesPanel", "Forge", "MessageEdit", "ModelPicker", "Onboarding",
    "SearchFiles", "Usage", "RightPanel", "Fleet",
];

/// Context keys Orbit's views add while a state holds, for `when`:
/// `Thread` carries `turnRunning`, `terminalOpen`, `previewOpen` and
/// `filesOpen`; `Composer` carries `composerEmpty`, and Home's `draft`.
/// `os == macos` (or `linux`, `windows`) tests the platform.
pub const STATE_KEYS: &[&str] = &["turnRunning", "terminalOpen", "previewOpen", "filesOpen", "composerEmpty", "draft"];

/// Marks the bindings plugins add (`crate::plugins`): after Orbit's
/// defaults, before the user's file, so the user's rules still win.
const PLUGIN_META: KeyBindingMetaIndex = KeyBindingMetaIndex(0x0B17_0002);

/// Marks the keys the user gave project run targets
/// (`crate::project::scripts`): like plugins', before the user's file.
pub const TARGET_META: KeyBindingMetaIndex = KeyBindingMetaIndex(0x0B17_0003);

/// Replaces the plugins' bindings.
pub fn set_plugin_bindings(bindings: Vec<KeyBinding>, cx: &mut App) {
    replace_bindings(PLUGIN_META, bindings, cx);
}

/// Replaces the run targets' own keys.
pub fn set_target_bindings(bindings: Vec<KeyBinding>, cx: &mut App) {
    replace_bindings(TARGET_META, bindings, cx);
}

/// Replaces the bindings marked `meta`, keeping the user's file last.
fn replace_bindings(meta: KeyBindingMetaIndex, bindings: Vec<KeyBinding>, cx: &mut App) {
    {
        let keymap = cx.key_bindings();
        let mut keymap = keymap.borrow_mut();
        let (user, rest): (Vec<KeyBinding>, Vec<KeyBinding>) =
            keymap.bindings().filter(|b| b.meta() != Some(meta)).cloned().partition(|b| b.meta() == Some(USER_META));
        keymap.clear();
        keymap.add_bindings(rest);
        keymap.add_bindings(bindings.into_iter().map(|b| b.with_meta(meta)));
        keymap.add_bindings(user);
    }
    cx.refresh_windows();
}

/// The outcome of reading the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// Rules that took effect.
    pub applied: usize,
    /// One line per rule that did not, plus warnings about overlaps.
    pub problems: Vec<String>,
}

struct KeymapState {
    path: PathBuf,
    modified: Option<SystemTime>,
    /// What the last read found wrong with the file.
    report: Report,
    /// The commands its rules are about, one per rule, as of the last read.
    commands: Vec<String>,
    /// Defaults the file gave new keys, as of the last read.
    replaced: Vec<Replaced>,
    /// Watches the file's folder while a window listens ([`watch`]).
    watcher: Option<notify::RecommendedWatcher>,
    /// Built-in bindings taken out of the keymap because the file binds
    /// their command to the same keys elsewhere ([`load`]); put back on the
    /// next read.
    hidden: Vec<KeyBinding>,
}

/// A default the file gave new keys: a `-command` rule right before a rule
/// binding the same command.
#[derive(Clone, Debug, PartialEq)]
struct Replaced {
    command: String,
    /// The new keys and context, normalised.
    keys: String,
    when: Option<String>,
    /// The default's keys, as the file writes them.
    old: String,
}

impl Global for KeymapState {}

/// Binds Orbit's defaults. Call once at start; call [`reload`] after every
/// other module has bound its keys, so the user's rules come last and win.
pub fn install(data_dir: &Path, cx: &mut App) {
    let defaults: Vec<KeyBinding> = actions::defaults()
        .into_iter()
        .filter_map(|binding| {
            let context = binding.context.map(|c| Rc::new(KeyBindingContextPredicate::parse(c).expect("default context")));
            KeyBinding::load(&expand_mod(binding.keys), binding.action, context, false, None, cx)
                .inspect_err(|err| log::error!("default binding {} failed: {err}", binding.keys))
                .ok()
        })
        .collect();
    cx.bind_keys(defaults);
    // The Fleet board's own keys (it has no init of its own).
    cx.bind_keys(crate::fleet::bindings());
    cx.set_global(KeymapState {
        path: data_dir.join(FILE_NAME),
        modified: None,
        report: Report::default(),
        commands: Vec::new(),
        replaced: Vec::new(),
        watcher: None,
        hidden: Vec::new(),
    });
}

/// The user's keybindings file.
pub fn path(cx: &App) -> PathBuf {
    cx.try_global::<KeymapState>().map(|s| s.path.clone()).unwrap_or_else(|| PathBuf::from(FILE_NAME))
}

/// Reads the file again if it changed since the last read; returns the new
/// report when it did.
pub fn reload_if_changed(cx: &mut App) -> Option<Report> {
    let state = cx.try_global::<KeymapState>()?;
    let modified = std::fs::metadata(&state.path).and_then(|m| m.modified()).ok();
    (modified != state.modified).then(|| reload(cx))
}

/// Starts watching the file: a message arrives on the returned channel each
/// time something in its folder touches it (an editor saving in place, or
/// writing a copy and renaming it over). The receiver calls
/// [`reload_if_changed`], which reads the file only when it really changed,
/// so the keymap's own writes and a burst of events cost one read. `None`
/// when the folder can't be watched; the file is still read again whenever
/// the window comes back to the front.
pub fn watch(cx: &mut App) -> Option<futures::channel::mpsc::UnboundedReceiver<()>> {
    let state = cx.try_global::<KeymapState>()?;
    let (watcher, changes) = watch_file(&state.path)
        .inspect_err(|err| log::warn!("can't watch {}: {err}", state.path.display()))
        .ok()?;
    cx.global_mut::<KeymapState>().watcher = Some(watcher);
    Some(changes)
}

/// Watches `path`'s folder (not the file: editors replace it) and sends one
/// message per event that names the file.
fn watch_file(path: &Path) -> notify::Result<(notify::RecommendedWatcher, futures::channel::mpsc::UnboundedReceiver<()>)> {
    use notify::Watcher as _;
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
    std::fs::create_dir_all(&folder).map_err(notify::Error::io)?;
    let name = path.file_name().map(|n| n.to_owned());
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if event.kind.is_access() {
            return;
        }
        if event.paths.iter().any(|p| p.file_name() == name.as_deref()) {
            let _ = tx.unbounded_send(());
        }
    })?;
    watcher.watch(&folder, notify::RecursiveMode::NonRecursive)?;
    Ok((watcher, rx))
}

/// Reads the file and replaces the user bindings with what it holds now.
pub fn reload(cx: &mut App) -> Report {
    let Some(state) = cx.try_global::<KeymapState>() else { return Report::default() };
    let path = state.path.clone();
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let text = std::fs::read_to_string(&path);
    let rules = text.as_ref().map(|t| parse(t).0).unwrap_or_default();
    let commands = rules.iter().filter_map(rule_command).map(str::to_owned).collect();
    let replaced = replaced_pairs(&rules);
    let (bindings, report, hide) = match text {
        Ok(text) => load(&text, cx),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (Vec::new(), Report::default(), Vec::new()),
        Err(err) => (Vec::new(), Report { applied: 0, problems: vec![format!("Couldn’t read the file: {err}")] }, Vec::new()),
    };
    let hidden_before = std::mem::take(&mut cx.global_mut::<KeymapState>().hidden);
    let hidden = {
        let keymap = cx.key_bindings();
        let mut keymap = keymap.borrow_mut();
        let all = keymap.bindings().filter(|b| b.meta() != Some(USER_META)).cloned().chain(hidden_before);
        let (hidden, kept): (Vec<KeyBinding>, Vec<KeyBinding>) =
            all.partition(|b| hide.iter().any(|(name, keys)| b.action().name() == name && binding_keys(b) == *keys));
        keymap.clear();
        keymap.add_bindings(kept);
        keymap.add_bindings(bindings);
        hidden
    };
    cx.refresh_windows();
    let state = cx.global_mut::<KeymapState>();
    state.hidden = hidden;
    state.modified = modified;
    state.report = report.clone();
    state.commands = commands;
    state.replaced = replaced;
    report
}

/// The defaults the rules give new keys: each `-command` rule directly
/// followed by a rule binding the same command, as [`rebind`] writes them.
fn replaced_pairs(rules: &[Rule]) -> Vec<Replaced> {
    rules
        .windows(2)
        .filter_map(|pair| match (&pair[0].target, &pair[1].target) {
            (Target::Unbind(removed), Target::Bind(bound)) if removed == bound => Some(Replaced {
                command: bound.clone(),
                keys: normal_keys(&pair[1].keys),
                when: normal_when(pair[1].when.as_deref()),
                old: pair[0].keys.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// What the last read of the file found.
pub fn last_report(cx: &App) -> Report {
    cx.try_global::<KeymapState>().map(|s| s.report.clone()).unwrap_or_default()
}

/// Creates the file with a short guide if it does not exist yet.
pub fn ensure_file(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, TEMPLATE)
}

const TEMPLATE: &str = r#"// Orbit key bindings. Rules here win over the defaults.
// `mod` is Cmd on macOS and Ctrl elsewhere. A leading "-" on a command
// removes that default from the key; "command": null silences the key.
// Contexts for "when": Workspace, Thread, Composer, Deck, Sidebar, Tiles,
// Terminal, Input, Usage, Fleet. "script.<id>.run" runs the project's run target
// with that id (its name in lowercase with dashes). Keys: turnRunning, terminalOpen, previewOpen,
// filesOpen (in Thread), composerEmpty (in Composer), os == macos. Combine
// them with &&, ||, ! and >. An unknown name is reported, not ignored.
// The keyboard shortcuts sheet (? or mod-/) lists every command.
[
  // { "key": "mod-shift-n", "command": "orbit::NewThread" },
  // { "key": "mod-n", "command": "-orbit::NewThread" },
]
"#;

/// The keystrokes that run `action` now (the binding menus show), as typed.
pub fn keystrokes_for(action: &dyn Action, cx: &App) -> Option<Vec<Keystroke>> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).last()?;
    Some(
        binding
            .keystrokes()
            .iter()
            .map(|k| Keystroke { modifiers: *k.modifiers(), key: k.key().into(), key_char: None })
            .collect(),
    )
}

// ── Bindings in effect ───────────────────────────────────────────────────

/// A binding in effect now.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveBinding {
    /// The command's name, `orbit::NewThread`.
    pub action: SharedString,
    /// As GPUI writes them (`ctrl-shift-k`; strokes of a chord separated by
    /// spaces).
    pub keys: String,
    pub strokes: Vec<Keystroke>,
    /// The context it applies in, as a `when` clause.
    pub when: Option<String>,
    /// It comes from the user's file.
    pub user: bool,
}

/// Every binding in effect, in the order they were added: none that a later
/// rule removed or silenced, and none of Orbit's internal markers.
pub fn live_bindings(cx: &App) -> Vec<LiveBinding> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut out = Vec::new();
    for binding in keymap.bindings() {
        let action = binding.action();
        let name = action.name();
        if name == NoAction.name() || action.as_any().is::<Unbind>() {
            continue;
        }
        // Still in effect: no later `-command` or null took it out.
        if !keymap.bindings_for_action(action).any(|b| std::ptr::eq(b, binding)) {
            continue;
        }
        let strokes: Vec<Keystroke> = binding
            .keystrokes()
            .iter()
            .map(|k| Keystroke { modifiers: *k.modifiers(), key: k.key().into(), key_char: None })
            .collect();
        let keys = strokes.iter().map(keys_text).collect::<Vec<_>>().join(" ");
        let name: SharedString = match action.as_any().downcast_ref::<crate::project::scripts::RunScript>() {
            Some(script) => format!("script.{}.run", script.id).into(),
            None => name.into(),
        };
        out.push(LiveBinding {
            action: name,
            keys,
            strokes,
            when: binding.predicate().map(|p| p.to_string()),
            user: binding.meta() == Some(USER_META),
        });
    }
    out
}

/// A keystroke as GPUI parses it: the platform modifier first, then
/// ctrl, alt, shift, fn and the key.
pub fn keys_text(stroke: &Keystroke) -> String {
    let m = &stroke.modifiers;
    let mut parts: Vec<&str> = Vec::new();
    let platform = if cfg!(target_os = "macos") { "cmd" } else { "super" };
    if cfg!(target_os = "macos") && m.platform {
        parts.push(platform);
    }
    if m.control {
        parts.push("ctrl");
    }
    if m.alt {
        parts.push("alt");
    }
    if m.shift {
        parts.push("shift");
    }
    if !cfg!(target_os = "macos") && m.platform {
        parts.push(platform);
    }
    if m.function {
        parts.push("fn");
    }
    parts.push(&stroke.key);
    parts.join("-")
}

/// Keys as the file writes them: the platform's command modifier as `mod`,
/// so the rule works on another platform too.
pub fn file_keys(keys: &str) -> String {
    let platform = if cfg!(target_os = "macos") { "cmd-" } else { "ctrl-" };
    keys.split_whitespace()
        .map(|stroke| match stroke.strip_prefix(platform) {
            Some(rest) if !rest.is_empty() => format!("mod-{rest}"),
            _ => stroke.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Keys in one spelling (`shift-mod-k` and `ctrl-shift-k` alike), to
/// compare rules written by hand with bindings.
fn normal_keys(keys: &str) -> String {
    expand_mod(keys).split_whitespace().map(normal_stroke).collect::<Vec<_>>().join(" ")
}

/// One keystroke, modifiers in [`keys_text`]'s order.
fn normal_stroke(stroke: &str) -> String {
    parse_stroke(stroke).map_or_else(|| stroke.to_owned(), |k| keys_text(&k))
}

/// Keys as GPUI or the file writes them (`ctrl-j`, `mod-k mod-s`), one
/// keystroke per stroke; one that doesn't parse is left out.
pub fn strokes(keys: &str) -> Vec<Keystroke> {
    expand_mod(keys).split_whitespace().filter_map(parse_stroke).collect()
}

fn parse_stroke(stroke: &str) -> Option<Keystroke> {
    let (mods, key) = match stroke.strip_suffix("--") {
        Some(mods) => (mods, "-"),
        None if stroke == "-" => ("", "-"),
        None => stroke.rsplit_once('-').unwrap_or(("", stroke)),
    };
    let mut modifiers = Modifiers::default();
    for part in mods.split('-').filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers.control = true,
            "alt" | "option" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            "fn" => modifiers.function = true,
            "cmd" | "super" | "win" | "platform" => modifiers.platform = true,
            "secondary" if cfg!(target_os = "macos") => modifiers.platform = true,
            "secondary" => modifiers.control = true,
            _ => return None,
        }
    }
    Some(Keystroke { modifiers, key: key.to_owned(), key_char: None })
}

/// A `when` clause as GPUI writes it back.
fn normal_when(when: Option<&str>) -> Option<String> {
    when.map(|w| KeyBindingContextPredicate::parse(w).map(|p| p.to_string()).unwrap_or_else(|_| w.to_owned()))
}

/// Two bindings of different commands on the same keys in the same
/// context: whichever was added last runs, the other never does.
/// Returns, per binding, the commands it clashes with.
pub fn conflicts(bindings: &[LiveBinding]) -> Vec<Vec<SharedString>> {
    bindings
        .iter()
        .map(|a| {
            let mut with: Vec<SharedString> = bindings
                .iter()
                .filter(|b| b.action != a.action && b.keys == a.keys && b.when == a.when)
                .map(|b| b.action.clone())
                .collect();
            with.dedup();
            with
        })
        .collect()
}

// ── Editing the file ─────────────────────────────────────────────────────

/// Gives `command` new keys. `old` is the binding replaced: one of the
/// user's own rules is rewritten where it stands; a default is removed
/// with a `-command` rule and the new keys added right after it, in the
/// same context.
pub fn rebind(command: &str, old: &LiveBinding, keys: &str, cx: &mut App) -> Result<Report, String> {
    let when = old.when.clone();
    rewrite(command, old, keys, when, cx)
}

/// Gives one binding of `command` a new `when` clause (`None`: everywhere),
/// the same way [`rebind`] gives it new keys. The clause is checked first:
/// one that doesn't parse or names an unknown context is refused.
pub fn set_when(command: &str, old: &LiveBinding, when: Option<&str>, cx: &mut App) -> Result<Report, String> {
    let when = when.map(str::trim).filter(|w| !w.is_empty());
    if let Some(when) = when {
        check_when_in(when, &registered_contexts(cx))?;
    }
    let keys = old.keys.clone();
    rewrite(command, old, &keys, when.map(str::to_owned), cx)
}

/// [`rebind`] and [`set_when`]: the binding `old` becomes `keys` in `when`.
fn rewrite(command: &str, old: &LiveBinding, keys: &str, when: Option<String>, cx: &mut App) -> Result<Report, String> {
    let (command, keys) = (command.to_owned(), file_keys(keys));
    let old_keys = file_keys(&old.keys);
    let (user, old_when) = (old.user, old.when.clone());
    edit(cx, move |text| {
        let new = Rule { keys: keys.clone(), target: Target::Bind(command.clone()), when: when.clone() };
        if user {
            let (old, old_when) = (normal_keys(&old_keys), normal_when(old_when.as_deref()));
            return replace_rule(text, |rule| {
                rule.target == Target::Bind(command.clone()) && normal_keys(&rule.keys) == old && normal_when(rule.when.as_deref()) == old_when
            }, &new);
        }
        append_rules(text, &[Rule { keys: old_keys.clone(), target: Target::Unbind(command.clone()), when: None }, new])
    })
}

/// Takes `binding` away from `command` and leaves its keys free: a default
/// is removed with a `-command` rule (Reset brings it back); one of the
/// file's own rules is deleted, keeping a removal written before it, so a
/// default it had replaced stays removed.
pub fn unassign(command: &str, binding: &LiveBinding, cx: &mut App) -> Result<Report, String> {
    let (command, keys, when, user) = (command.to_owned(), binding.keys.clone(), binding.when.clone(), binding.user);
    edit(cx, move |text| unassign_rule(text, &command, &keys, when.as_deref(), user))
}

/// [`unassign`] on the file's text.
pub(crate) fn unassign_rule(text: &str, command: &str, keys: &str, when: Option<&str>, user: bool) -> Result<String, String> {
    if !user {
        return append_rules(text, &[Rule { keys: file_keys(keys), target: Target::Unbind(command.to_owned()), when: None }]);
    }
    let (spans, _) = rule_spans(text).ok_or_else(|| BROKEN.to_owned())?;
    let (keys, when) = (normal_keys(keys), normal_when(when));
    let bind = Target::Bind(command.to_owned());
    let found = spans.iter().rposition(|span| {
        rule_at(&text[span.clone()]).is_some_and(|r| r.target == bind && normal_keys(&r.keys) == keys && normal_when(r.when.as_deref()) == when)
    });
    match found {
        Some(ix) => Ok(remove_spans(text, &spans, &[ix])),
        None => Err("That binding isn’t in the bindings file any more.".to_owned()),
    }
}

/// Takes one of the user's bindings out again: its rule, and the
/// `-command` rule right before it when the pair gave a default new keys,
/// so that default comes back.
pub fn reset_binding(command: &str, binding: &LiveBinding, cx: &mut App) -> Result<Report, String> {
    let (command, keys, when) = (command.to_owned(), binding.keys.clone(), binding.when.clone());
    edit(cx, move |text| reset_rule(text, &command, &keys, when.as_deref()))
}

/// The default `binding` took the place of, as GPUI writes keys
/// (`ctrl-j`), when the file gave that default new keys.
pub fn replaced_keys(command: &str, binding: &LiveBinding, cx: &App) -> Option<String> {
    let state = cx.try_global::<KeymapState>()?;
    let (keys, when) = (normal_keys(&binding.keys), normal_when(binding.when.as_deref()));
    state.replaced.iter().find(|r| r.command == command && r.keys == keys && r.when == when).map(|r| normal_keys(&r.old))
}

/// How many rules of the user's file are about `command`.
pub fn rules_about(command: &str, cx: &App) -> usize {
    cx.try_global::<KeymapState>().map_or(0, |s| s.commands.iter().filter(|c| *c == command).count())
}

/// Binds `command` to `keys` as well, everywhere.
pub fn add_binding(command: &str, keys: &str, cx: &mut App) -> Result<Report, String> {
    let rule = Rule { keys: file_keys(keys), target: Target::Bind(command.to_owned()), when: None };
    edit(cx, move |text| append_rules(text, std::slice::from_ref(&rule)))
}

/// Takes out every rule of the user's about `command`: its defaults come
/// back.
pub fn reset_command(command: &str, cx: &mut App) -> Result<Report, String> {
    let command = command.to_owned();
    edit(cx, move |text| remove_rules(text, |rule| rule_command(rule) == Some(command.as_str())))
}

/// The commands the user's file has rules about (binding or removing), as
/// of its last read.
pub fn commands_in_file(cx: &App) -> Vec<String> {
    cx.try_global::<KeymapState>().map(|s| s.commands.clone()).unwrap_or_default()
}

fn rule_command(rule: &Rule) -> Option<&str> {
    match &rule.target {
        Target::Bind(name) | Target::Unbind(name) => Some(name),
        Target::Silence => None,
    }
}

/// Rewrites the file through `change` (from the guide when there is none
/// yet), atomically, then reloads the keymap.
fn edit(cx: &mut App, change: impl FnOnce(&str) -> Result<String, String>) -> Result<Report, String> {
    let path = path(cx);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) if !text.trim().is_empty() => text,
        Ok(_) => TEMPLATE.to_owned(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => TEMPLATE.to_owned(),
        Err(err) => return Err(format!("Couldn’t read {}: {err}", path.display())),
    };
    let next = change(&text)?;
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, next)?;
        std::fs::rename(tmp, &path)
    };
    write().map_err(|err| format!("Couldn’t save {}: {err}", path.display()))?;
    Ok(reload(cx))
}

/// Where each rule object of the top-level array is, and where the array
/// closes; `None` when the text is not an array.
fn rule_spans(text: &str) -> Option<(Vec<std::ops::Range<usize>>, usize)> {
    let mut spans = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let (mut in_string, mut escaped) = (false, false);
    let bytes = text.as_bytes();
    let mut ix = 0;
    while ix < bytes.len() {
        let b = bytes[ix];
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            ix += 1;
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'/' if bytes.get(ix + 1) == Some(&b'/') => {
                ix = text[ix..].find('\n').map_or(bytes.len(), |n| ix + n);
                continue;
            }
            b'/' if bytes.get(ix + 1) == Some(&b'*') => {
                ix = text[ix + 2..].find("*/").map_or(bytes.len(), |n| ix + 2 + n + 2);
                continue;
            }
            b'[' | b'{' => {
                if depth == 1 && b == b'{' {
                    start = ix;
                }
                if depth == 0 && b != b'[' {
                    return None;
                }
                depth += 1;
            }
            b']' | b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 1 && b == b'}' {
                    spans.push(start..ix + 1);
                }
                if depth == 0 {
                    return (b == b']').then_some((spans, ix));
                }
            }
            _ => {}
        }
        ix += 1;
    }
    None
}

/// The rule written in `object` (one element of the array).
fn rule_at(object: &str) -> Option<Rule> {
    let (rules, problems) = parse(&format!("[{object}]"));
    if !problems.is_empty() {
        return None;
    }
    rules.into_iter().next()
}

/// Takes the rules `matches` picks out of the text, with their commas and,
/// when they had them to themselves, their lines.
pub(crate) fn remove_rules(text: &str, matches: impl Fn(&Rule) -> bool) -> Result<String, String> {
    let (spans, _) = rule_spans(text).ok_or_else(|| BROKEN.to_owned())?;
    let picked: Vec<usize> = spans.iter().enumerate().filter(|(_, span)| rule_at(&text[(*span).clone()]).is_some_and(|rule| matches(&rule))).map(|(ix, _)| ix).collect();
    Ok(remove_spans(text, &spans, &picked))
}

/// [`reset_binding`] on the file's text: the last rule binding `command`
/// to `keys` (as GPUI writes them) in `when`, and the `-command` rule
/// right before it.
pub(crate) fn reset_rule(text: &str, command: &str, keys: &str, when: Option<&str>) -> Result<String, String> {
    let (spans, _) = rule_spans(text).ok_or_else(|| BROKEN.to_owned())?;
    let rules: Vec<Option<Rule>> = spans.iter().map(|span| rule_at(&text[span.clone()])).collect();
    let (keys, when) = (normal_keys(keys), normal_when(when));
    let bind = Target::Bind(command.to_owned());
    let found = rules.iter().rposition(|rule| {
        rule.as_ref().is_some_and(|r| r.target == bind && normal_keys(&r.keys) == keys && normal_when(r.when.as_deref()) == when)
    });
    let Some(ix) = found else { return Err("That binding isn’t in the bindings file any more.".to_owned()) };
    let mut picked = vec![ix];
    if ix > 0 && rules[ix - 1].as_ref().is_some_and(|r| r.target == Target::Unbind(command.to_owned())) {
        picked.push(ix - 1);
    }
    Ok(remove_spans(text, &spans, &picked))
}

/// Rewrites the first rule `matches` picks as `rule`, where it stands;
/// comments around it stay.
pub(crate) fn replace_rule(text: &str, matches: impl Fn(&Rule) -> bool, rule: &Rule) -> Result<String, String> {
    let (spans, _) = rule_spans(text).ok_or_else(|| BROKEN.to_owned())?;
    match spans.iter().find(|span| rule_at(&text[(*span).clone()]).is_some_and(|r| matches(&r))) {
        Some(span) => {
            let mut out = text.to_owned();
            out.replace_range(span.clone(), &rule_json(rule));
            Ok(out)
        }
        // Gone since the page was drawn: add it.
        None => append_rules(text, std::slice::from_ref(rule)),
    }
}

/// Takes the rules at `picked` (indexes into `spans`) out of the text, with
/// their commas and, when they had them to themselves, their lines.
fn remove_spans(text: &str, spans: &[std::ops::Range<usize>], picked: &[usize]) -> String {
    let mut out = text.to_owned();
    for (ix, span) in spans.iter().enumerate().rev() {
        if !picked.contains(&ix) {
            continue;
        }
        let (mut start, mut end) = (span.start, span.end);
        let rest = &text[end..];
        let gap = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        if rest[gap..].starts_with(',') {
            end += gap + 1;
        }
        let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
        let after = &text[end..];
        let line_end = after.find('\n').map_or(after.len(), |n| n + 1);
        if text[line_start..start].trim().is_empty() && after[..line_end].trim().is_empty() {
            start = line_start;
            end += line_end;
        }
        out.replace_range(start..end, "");
    }
    out
}

/// Adds rules at the end of the array, each on its own line.
pub(crate) fn append_rules(text: &str, rules: &[Rule]) -> Result<String, String> {
    let (spans, close) = rule_spans(text).ok_or_else(|| BROKEN.to_owned())?;
    let mut out = String::with_capacity(text.len() + 80 * rules.len());
    let mut from = 0;
    // The last rule needs a comma before the new ones follow it.
    if let Some(last) = spans.last() {
        let between = strip_jsonc(&text[last.end..close]);
        if !between.trim_start().starts_with(',') {
            out.push_str(&text[..last.end]);
            out.push(',');
            from = last.end;
        }
    }
    let line_start = text[..close].rfind('\n').map_or(0, |n| n + 1);
    let at = if text[line_start..close].trim().is_empty() { line_start } else { close };
    out.push_str(&text[from..at]);
    if at == close {
        out.push('\n');
    }
    for rule in rules {
        out.push_str("  ");
        out.push_str(&rule_json(rule));
        out.push_str(",\n");
    }
    out.push_str(&text[at..]);
    Ok(out)
}

const BROKEN: &str = "The bindings file isn’t a list of rules right now. Fix it in Edit…, or move it away to start a new one.";

fn rule_json(rule: &Rule) -> String {
    let quote = |s: &str| sonic_rs::to_string(s).unwrap_or_else(|_| format!("\"{s}\""));
    let command = match &rule.target {
        Target::Bind(name) => quote(name),
        Target::Unbind(name) => quote(&format!("-{name}")),
        Target::Silence => "null".to_owned(),
    };
    let mut json = format!("{{ \"key\": {}, \"command\": {command}", quote(&rule.keys));
    if let Some(when) = &rule.when {
        json.push_str(&format!(", \"when\": {}", quote(when)));
    }
    json.push_str(" }");
    json
}

// ── Parsing ──────────────────────────────────────────────────────────────

#[derive(serde::Deserialize)]
struct RawRule {
    key: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    when: Option<String>,
}

/// A rule as written, checked for shape but not yet resolved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Rule {
    pub keys: String,
    pub target: Target,
    pub when: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    Bind(String),
    /// `-command`: remove that command from the key.
    Unbind(String),
    /// `null`: the key does nothing (in `when`).
    Silence,
}

/// Parses the file's text into rules, and problems for entries that are not
/// rules at all.
pub(crate) fn parse(text: &str) -> (Vec<Rule>, Vec<String>) {
    let clean = strip_jsonc(text);
    if clean.trim().is_empty() {
        return (Vec::new(), Vec::new());
    }
    let raw: Vec<RawRule> = match sonic_rs::from_str(&clean) {
        Ok(raw) => raw,
        Err(err) => return (Vec::new(), vec![format!("The file is not a JSON array of rules: {err}")]),
    };
    let mut rules = Vec::new();
    let mut problems = Vec::new();
    for (ix, raw) in raw.into_iter().enumerate() {
        let n = ix + 1;
        let Some(keys) = raw.key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()) else {
            problems.push(format!("Rule {n}: \"key\" is missing."));
            continue;
        };
        let target = match raw.command.as_deref().map(str::trim) {
            None => Target::Silence,
            Some("") => {
                problems.push(format!("Rule {n} ({keys}): \"command\" is empty."));
                continue;
            }
            Some(name) => match name.strip_prefix('-') {
                Some(name) => Target::Unbind(qualify(name)),
                None => Target::Bind(qualify(name)),
            },
        };
        let when = raw.when.map(|w| w.trim().to_owned()).filter(|w| !w.is_empty());
        rules.push(Rule { keys, target, when });
    }
    (rules, problems)
}

/// `NewThread` and `orbit::NewThread` both name Orbit's command;
/// `script.<id>.run` names a project's run target and stays as it is.
fn qualify(name: &str) -> String {
    let name = name.trim();
    if name.contains("::") || name.starts_with("script.") { name.to_owned() } else { format!("orbit::{name}") }
}

/// The action a rule's command names: a registered command, or a run
/// target's `script.<id>.run`.
fn build_command(name: &str, cx: &App) -> Result<Box<dyn Action>, String> {
    if name.starts_with("script.") {
        return crate::project::scripts::command_script_id(name)
            .map(|id| Box::new(crate::project::scripts::RunScript { id: id.to_owned() }) as Box<dyn Action>)
            .ok_or_else(|| format!("“{name}” is not script.<id>.run with an id of lowercase letters, digits and dashes"));
    }
    cx.build_action(name, None).map_err(|_| format!("unknown command “{name}”"))
}

/// Checks a `when` clause: it must parse and name only known contexts and
/// context keys. An unknown name is an error, never quietly false, so a
/// typo can't leave a rule that never runs.
pub(crate) fn check_when(when: &str) -> Result<KeyBindingContextPredicate, String> {
    check_when_in(when, &[])
}

/// [`check_when`], also accepting the contexts in `registered`.
pub(crate) fn check_when_in(when: &str, registered: &[SharedString]) -> Result<KeyBindingContextPredicate, String> {
    let predicate = KeyBindingContextPredicate::parse(when).map_err(|err| format!("\"when\" does not parse: {err}"))?;
    let mut names = Vec::new();
    identifiers(&predicate, &mut names);
    let known = |name: &SharedString| {
        KNOWN_CONTEXTS.contains(&name.as_ref()) || STATE_KEYS.contains(&name.as_ref()) || registered.contains(name)
    };
    match names.into_iter().find(|name| !known(name)) {
        Some(unknown) => Err(format!("\"when\" names an unknown context “{unknown}”")),
        None => Ok(predicate),
    }
}

/// Every context the built-in bindings (not the user's) name.
pub(crate) fn registered_contexts(cx: &App) -> Vec<SharedString> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut out = Vec::new();
    for binding in keymap.bindings().filter(|b| b.meta() != Some(USER_META)) {
        if let Some(predicate) = binding.predicate() {
            identifiers(&predicate, &mut out);
        }
    }
    out.sort();
    out.dedup();
    out
}

fn identifiers(predicate: &KeyBindingContextPredicate, out: &mut Vec<SharedString>) {
    use KeyBindingContextPredicate as P;
    match predicate {
        P::Identifier(name) => out.push(name.clone()),
        // `mode == editor` tests a key on a context; the key is not a context.
        P::Equal(..) | P::NotEqual(..) => {}
        P::Not(inner) => identifiers(inner, out),
        P::Descendant(a, b) | P::And(a, b) | P::Or(a, b) => {
            identifiers(a, out);
            identifiers(b, out);
        }
    }
}

/// A binding's keys in [`normal_keys`]'s spelling.
fn binding_keys(binding: &KeyBinding) -> String {
    binding
        .keystrokes()
        .iter()
        .map(|k| keys_text(&Keystroke { modifiers: *k.modifiers(), key: k.key().into(), key_char: None }))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Resolves rules into bindings against the registered commands. Also
/// returns the built-in bindings to take out of the keymap, as (command,
/// keys): a `-command` rule whose keys a later rule binds to the same
/// command again (in another `when`) can't be a GPUI unbind, which would
/// silence the new rule too, so the default goes instead.
fn load(text: &str, cx: &App) -> (Vec<KeyBinding>, Report, Vec<(String, String)>) {
    let (rules, mut problems) = parse(text);
    let registered = registered_contexts(cx);
    let mut bindings = Vec::new();
    let mut hide = Vec::new();
    let mut seen: Vec<(String, Option<String>, String)> = Vec::new();
    for (ix, rule) in rules.iter().enumerate() {
        let n = ix + 1;
        let keys = expand_mod(&rule.keys);
        let context = match rule.when.as_deref().map(|when| check_when_in(when, &registered)).transpose() {
            Ok(predicate) => predicate.map(Rc::new),
            Err(message) => {
                problems.push(format!("Rule {n} ({}): {message}.", rule.keys));
                continue;
            }
        };
        let action: Box<dyn Action> = match &rule.target {
            Target::Bind(name) => match build_command(name, cx) {
                Ok(action) => action,
                Err(message) => {
                    problems.push(format!("Rule {n} ({}): {message}.", rule.keys));
                    continue;
                }
            },
            Target::Unbind(name) => {
                if name.starts_with("script.") {
                    problems.push(format!("Rule {n} ({}): a run target has no default to remove; delete its rule instead.", rule.keys));
                    continue;
                }
                if cx.build_action(name, None).is_err() {
                    problems.push(format!("Rule {n} ({}): unknown command “{name}”.", rule.keys));
                    continue;
                }
                let keys = normal_keys(&rule.keys);
                let bound_again = rules[ix + 1..]
                    .iter()
                    .any(|later| later.target == Target::Bind(name.clone()) && normal_keys(&later.keys) == keys);
                if bound_again {
                    hide.push((name.clone(), keys));
                    continue;
                }
                Box::new(Unbind(name.clone().into()))
            }
            Target::Silence => Box::new(NoAction),
        };
        match KeyBinding::load(&keys, action, context, false, None, cx) {
            Ok(binding) => bindings.push(binding.with_meta(USER_META)),
            Err(err) => {
                problems.push(format!("Rule {n}: “{}” is not a key: {err}.", rule.keys));
                continue;
            }
        }
        if let Target::Bind(name) = &rule.target {
            if let Some((_, _, other)) = seen.iter().find(|(k, w, _)| *k == keys && *w == rule.when)
                && other != name
            {
                problems.push(format!("Rule {n} ({}): also bound to {other} earlier in the file; this rule wins.", rule.keys));
            }
            seen.push((keys, rule.when.clone(), name.clone()));
        }
    }
    let applied = bindings.len() + hide.len();
    (bindings, Report { applied, problems }, hide)
}

/// JSON with comments and trailing commas, as editors write keybinding
/// files, made into plain JSON. Strings are left alone.
pub(crate) fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            match ch {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (ch, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(ch);
            }
            ('/', Some('/')) => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            _ => out.push(ch),
        }
    }
    remove_trailing_commas(&out)
}

fn remove_trailing_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    let chars: Vec<char> = text.chars().collect();
    for (ix, &ch) in chars.iter().enumerate() {
        if in_string {
            out.push(ch);
            match ch {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
        }
        if ch == ',' && chars[ix + 1..].iter().find(|c| !c.is_whitespace()).is_some_and(|c| *c == ']' || *c == '}') {
            continue;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        LiveBinding, Rule, TEMPLATE, Target, append_rules, check_when, conflicts, file_keys, parse, remove_rules, replace_rule, replaced_pairs,
        reset_rule, strip_jsonc,
    };

    fn bind(keys: &str, command: &str) -> Rule {
        Rule { keys: keys.into(), target: Target::Bind(command.into()), when: None }
    }

    #[test]
    fn rules_are_added_after_the_others_and_comments_stay() {
        let text = "// mine\n[\n  // the palette\n  { \"key\": \"mod-k\", \"command\": \"OpenPalette\" } // inline\n]\n";
        let added = append_rules(text, &[bind("mod-j", "orbit::GoInbox")]).unwrap();
        assert!(added.contains("// the palette") && added.contains("// inline") && added.starts_with("// mine"));
        let (rules, problems) = parse(&added);
        assert!(problems.is_empty(), "{added}");
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[1], bind("mod-j", "orbit::GoInbox"));
        // Into the guide the file starts as.
        let fresh = append_rules(TEMPLATE, &[bind("a", "orbit::NewThread")]).unwrap();
        assert_eq!(parse(&fresh).0, [bind("a", "orbit::NewThread")]);
        // An array on one line.
        assert_eq!(parse(&append_rules("[]", &[bind("b", "orbit::NewThread")]).unwrap()).0.len(), 1);
    }

    #[test]
    fn rules_are_removed_with_their_line() {
        let text = "[\n  { \"key\": \"a\", \"command\": \"NewThread\" },\n  // keep me\n  { \"key\": \"b\", \"command\": \"-orbit::GoInbox\" },\n  { \"key\": \"c\", \"command\": \"GoFleet\" }\n]\n";
        let out = remove_rules(text, |r| r.keys == "b").unwrap();
        assert!(out.contains("// keep me") && !out.contains("\"b\""), "{out}");
        assert_eq!(parse(&out).0.len(), 2);
        // The last one, without a comma after it.
        let out = remove_rules(text, |r| r.keys == "c").unwrap();
        assert_eq!(parse(&out).0.iter().map(|r| r.keys.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!(parse(&out).1.is_empty(), "{out}");
        // A file that is not an array is left alone.
        assert!(remove_rules("{ nope", |_| true).is_err());
        assert!(append_rules("{}", &[]).is_err());
    }

    #[test]
    fn one_binding_resets_with_the_removal_written_for_it() {
        let text = "// mine\n[\n  // the deck\n  { \"key\": \"j\", \"command\": \"-orbit::DeckNext\" },\n  { \"key\": \"x\", \"command\": \"orbit::DeckNext\", \"when\": \"Deck && !Input\" },\n  // extra\n  { \"key\": \"mod-j\", \"command\": \"orbit::DeckNext\" },\n]\n";
        let pairs = replaced_pairs(&parse(text).0);
        assert_eq!(pairs.len(), 1, "only a removal right before a binding pairs with it");
        assert_eq!((pairs[0].keys.as_str(), pairs[0].old.as_str()), ("x", "j"));
        // The rebound key: both rules go, the default comes back, comments stay.
        let out = reset_rule(text, "orbit::DeckNext", "x", Some("Deck && !Input")).unwrap();
        assert!(out.contains("// the deck") && out.contains("// extra") && out.starts_with("// mine"), "{out}");
        assert_eq!(parse(&out).0, [Rule { keys: "mod-j".into(), target: Target::Bind("orbit::DeckNext".into()), when: None }]);
        // An added key: only its rule goes.
        let platform = if cfg!(target_os = "macos") { "cmd-j" } else { "ctrl-j" };
        let out = reset_rule(text, "orbit::DeckNext", platform, None).unwrap();
        assert_eq!(parse(&out).0.len(), 2);
        assert!(out.contains("-orbit::DeckNext") && out.contains("\"x\""), "{out}");
        assert!(reset_rule(text, "orbit::DeckNext", "q", None).is_err(), "a binding the file doesn't have");
    }

    #[test]
    fn unassigning_frees_the_keys_and_keeps_a_replaced_default_out() {
        // A default: a removal is added.
        let text = "[\n]\n";
        let out = super::unassign_rule(text, "orbit::GoInbox", "mod-i", None, false).unwrap();
        assert_eq!(parse(&out).0, vec![Rule { keys: "mod-i".into(), target: Target::Unbind("orbit::GoInbox".into()), when: None }]);
        // The file's own keys that replaced a default: only they go.
        let text = "[\n  { \"key\": \"mod-i\", \"command\": \"-orbit::GoInbox\" },\n  { \"key\": \"mod-y\", \"command\": \"orbit::GoInbox\", \"when\": \"Workspace\" },\n]\n";
        let out = super::unassign_rule(text, "orbit::GoInbox", "mod-y", Some("Workspace"), true).unwrap();
        assert_eq!(parse(&out).0, vec![Rule { keys: "mod-i".into(), target: Target::Unbind("orbit::GoInbox".into()), when: None }]);
        assert!(super::unassign_rule(text, "orbit::GoInbox", "mod-z", None, true).is_err());
    }

    #[test]
    fn a_users_rule_is_rewritten_where_it_stands() {
        let text = "[\n  { \"key\": \"a\", \"command\": \"orbit::GoInbox\" }, // inbox\n  { \"key\": \"b\", \"command\": \"orbit::GoFleet\" },\n]\n";
        let new = Rule { keys: "c".into(), target: Target::Bind("orbit::GoInbox".into()), when: None };
        let out = replace_rule(text, |r| r.keys == "a", &new).unwrap();
        assert!(out.contains("// inbox"), "{out}");
        let keys: Vec<String> = parse(&out).0.into_iter().map(|r| r.keys).collect();
        assert_eq!(keys, ["c", "b"], "same place, so a pair written before it stays a pair");
    }

    #[test]
    fn keys_written_any_way_compare_equal() {
        use super::normal_keys;
        assert_eq!(normal_keys("shift-ctrl-k"), normal_keys("ctrl-shift-k"));
        assert_eq!(normal_keys("mod-k mod-s"), normal_keys(&crate::actions::expand_mod("mod-k mod-s")));
        assert_eq!(normal_keys("ctrl--"), "ctrl--");
        assert_eq!(normal_keys("escape"), "escape");
    }

    #[test]
    fn the_command_modifier_is_written_as_mod() {
        let platform = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        assert_eq!(file_keys(&format!("{platform}-shift-k")), "mod-shift-k");
        assert_eq!(file_keys(&format!("{platform}-k {platform}-s")), "mod-k mod-s");
        assert_eq!(file_keys("alt-left"), "alt-left");
        assert_eq!(file_keys(&format!("{platform}--")), "mod--");
    }

    #[test]
    fn the_same_keys_in_the_same_context_clash() {
        let live = |action: &str, keys: &str, when: Option<&str>| LiveBinding {
            action: action.to_owned().into(),
            keys: keys.into(),
            strokes: Vec::new(),
            when: when.map(str::to_owned),
            user: false,
        };
        let bindings = [
            live("a", "ctrl-k", None),
            live("b", "ctrl-k", None),
            live("c", "ctrl-k", Some("Deck")),
            live("a", "ctrl-j", None),
        ];
        let found = conflicts(&bindings);
        assert_eq!(found[0], ["b"]);
        assert_eq!(found[1], ["a"]);
        assert!(found[2].is_empty(), "another context is not a clash");
        assert!(found[3].is_empty());
    }

    #[test]
    fn orbits_defaults_never_clash() {
        let defaults: Vec<LiveBinding> = crate::actions::defaults()
            .into_iter()
            .map(|b| LiveBinding {
                action: b.action.name().into(),
                keys: crate::actions::expand_mod(b.keys),
                strokes: Vec::new(),
                when: b.context.map(str::to_owned),
                user: false,
            })
            .collect();
        for (binding, with) in defaults.iter().zip(conflicts(&defaults)) {
            assert!(with.is_empty(), "{} on {} clashes with {with:?}", binding.action, binding.keys);
        }
    }

    #[test]
    fn comments_and_trailing_commas_are_accepted() {
        let text = r#"[
            // a comment with "quotes" and a // slash
            { "key": "mod-k", "command": "orbit::OpenPalette", }, /* block */
            { "key": "ctrl-/", "command": "Say \"hi\" // not a comment" },
        ]"#;
        let clean = strip_jsonc(text);
        assert!(clean.contains(r#""Say \"hi\" // not a comment""#));
        let (rules, problems) = parse(text);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0], Rule { keys: "mod-k".into(), target: Target::Bind("orbit::OpenPalette".into()), when: None });
    }

    #[test]
    fn rules_name_commands_three_ways() {
        let (rules, problems) = parse(
            r#"[{"key":"a","command":"NewThread"},{"key":"b","command":"-orbit::GoInbox"},{"key":"c","command":null},{"command":"x"}]"#,
        );
        assert_eq!(rules[0].target, Target::Bind("orbit::NewThread".into()));
        assert_eq!(rules[1].target, Target::Unbind("orbit::GoInbox".into()));
        assert_eq!(rules[2].target, Target::Silence);
        assert_eq!(problems.len(), 1, "the rule without a key is reported");
    }

    #[test]
    fn a_broken_file_is_one_problem_not_a_crash() {
        let (rules, problems) = parse("{ not json");
        assert!(rules.is_empty());
        assert_eq!(problems.len(), 1);
        assert_eq!(parse("  // only a comment\n").0.len(), 0);
    }

    #[test]
    fn the_right_panel_key_hides_the_panel_and_brings_back_its_tabs() {
        use crate::thread::right_panel::{Surface, Tabs};
        let mut tabs = Tabs::default();
        tabs.open(Surface::Files);
        tabs.open(Surface::Browser);
        tabs.toggle();
        assert!(!tabs.shown(), "hidden");
        tabs.toggle();
        assert!(tabs.showing(&Surface::Browser), "back on the tab it showed");
        assert_eq!(tabs.tabs().len(), 2);
    }

    #[test]
    fn every_default_names_known_contexts() {
        for binding in crate::actions::defaults() {
            if let Some(when) = binding.context {
                assert!(check_when(when).is_ok(), "{when}: {:?}", check_when(when).err());
            }
        }
        // The Fleet board's keys, bound beside the defaults.
        assert!(check_when(&format!("{} && !Input", crate::fleet::CONTEXT)).is_ok());
        assert_eq!(crate::fleet::bindings().len(), 5);
    }

    #[test]
    fn context_keys_test_what_holds_and_typos_are_errors() {
        use gpui_kit::KeyBindingContextPredicate as P;
        let running = crate::thread::thread_context(true, false, false, true);
        let idle = crate::thread::thread_context(false, true, false, false);
        let when = check_when("Thread && turnRunning && !terminalOpen").unwrap();
        assert!(when.eval(std::slice::from_ref(&running)));
        assert!(!when.eval(std::slice::from_ref(&idle)));
        assert!(P::parse("filesOpen").unwrap().eval(&[running]));
        assert!(check_when("Composer && composerEmpty").is_ok());
        assert!(check_when("Thread && os == macos").is_ok());
        let err = check_when("Thread && terminalFocus").unwrap_err();
        assert!(err.contains("terminalFocus"), "T3's key is not quietly false: {err}");
        // A context a built-in binding names is known without a list entry.
        assert!(super::check_when_in("Pane && Thread", &["Pane".into()]).is_ok());
    }

    #[test]
    fn the_file_is_watched_where_editors_replace_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(super::FILE_NAME);
        let (_watcher, mut changes) = super::watch_file(&path).unwrap();
        // An editor writes a copy and renames it over the file.
        let copy = dir.path().join("keybindings.json.swp");
        std::fs::write(&copy, "[]").unwrap();
        std::fs::rename(&copy, &path).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if changes.try_recv().is_ok() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no change seen");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn when_clauses_must_name_real_contexts() {
        assert!(check_when("Deck && !Input").is_ok());
        assert!(check_when("Input && mode == editor").is_ok(), "keys on a context are not contexts");
        assert!(check_when("Workspace > Composer").is_ok());
        let err = check_when("Workpsace").unwrap_err();
        assert!(err.contains("Workpsace"), "{err}");
    }
}

#[cfg(test)]
mod ui_tests {
    //! The keymap in a real window: contexts, the user's file, unbinding.
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Bounds, Context, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, Window, WindowBounds, WindowOptions, div, px, size,
    };

    use crate::actions::*;

    type Log = Rc<RefCell<Vec<String>>>;

    /// Workspace > Deck > Input, each with its own focus handle.
    struct Harness {
        deck: FocusHandle,
        input: FocusHandle,
        log: Log,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let log = |name: &'static str, log: &Log| {
                let log = log.clone();
                move |_: &dyn std::any::Any| log.borrow_mut().push(name.to_owned())
            };
            let (next, shortcuts, pick) = (log("next", &self.log), log("shortcuts", &self.log), self.log.clone());
            div()
                .key_context("Workspace")
                .size_full()
                .on_action(move |a: &DeckNext, _, _| next(a))
                .on_action(move |a: &ShowShortcuts, _, _| shortcuts(a))
                .on_action(move |a: &DeckPick, _, _| pick.borrow_mut().push(format!("pick {}", a.index)))
                .on_action({
                    let log = self.log.clone();
                    move |a: &crate::project::scripts::RunScript, _, _| log.borrow_mut().push(format!("script {}", a.id))
                })
                .child(
                    div()
                        .key_context("Deck")
                        .track_focus(&self.deck)
                        .size_full()
                        .child(div().key_context("Input").track_focus(&self.input).size_full()),
                )
        }
    }

    fn open(cx: &mut TestAppContext, user_file: &str) -> (gpui_kit::AnyWindowHandle, Log, FocusHandle, FocusHandle, super::Report) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(super::FILE_NAME), user_file).unwrap();
        let report = cx.update(|cx| {
            gpui_kit::init(cx);
            super::install(dir.path(), cx);
            super::reload(cx)
        });
        let log: Log = Rc::default();
        let (handle, deck, input) = cx.update(|cx| {
            let log = log.clone();
            let opened = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(Default::default(), size(px(400.), px(300.))))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| Harness { deck: cx.focus_handle(), input: cx.focus_handle(), log }),
            )
            .expect("open test window");
            let view = opened.1.clone();
            let (deck, input) = (view.read(cx).deck.clone(), view.read(cx).input.clone());
            (opened.0, deck, input)
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        (handle, log, deck, input, report)
    }

    #[gpui_kit::test]
    fn deck_keys_work_in_the_deck_and_never_while_typing(cx: &mut TestAppContext) {
        let (handle, log, deck, input, report) = open(cx, "[]");
        assert!(report.problems.is_empty());
        cx.update_window(handle, |_, window, cx| {
            deck.focus(window, cx);
            window.render_frame(cx);
            window.press("j", cx);
            window.press("3", cx);
            window.press("shift-/", cx);
            input.focus(window, cx);
            window.render_frame(cx);
            window.press("j", cx);
            window.press("shift-/", cx);
        })
        .unwrap();
        assert_eq!(*log.borrow(), vec!["next", "pick 2", "shortcuts"]);
    }

    #[gpui_kit::test]
    fn settings_rebinds_a_default_and_its_reset_brings_it_back(cx: &mut TestAppContext) {
        let (handle, log, deck, _, _) = open(cx, "[]");
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| cx.global_mut::<super::KeymapState>().path = dir.path().join(super::FILE_NAME));
        let press = |keys: &'static [&'static str], cx: &mut TestAppContext| {
            log.borrow_mut().clear();
            cx.update_window(handle, |_, window, cx| {
                deck.focus(window, cx);
                window.render_frame(cx);
                for key in keys {
                    window.press(key, cx);
                }
            })
            .unwrap();
            log.borrow().len()
        };
        cx.update(|cx| {
            let old = super::live_bindings(cx).into_iter().find(|b| b.action == "orbit::DeckNext" && b.keys == "j").unwrap();
            assert_eq!(old.when.as_deref(), Some("Deck && !Input"));
            let report = super::rebind("orbit::DeckNext", &old, "x", cx).unwrap();
            assert!(report.problems.is_empty(), "{:?}", report.problems);
            assert_eq!(super::commands_in_file(cx), ["orbit::DeckNext", "orbit::DeckNext"]);
        });
        assert_eq!(press(&["j"], cx), 0, "the old keys no longer run it");
        assert_eq!(press(&["x", "down"], cx), 2, "the new keys do, in the same context, and the other default stays");
        cx.update(|cx| {
            super::reset_command("orbit::DeckNext", cx).unwrap();
            assert!(super::commands_in_file(cx).is_empty());
        });
        assert_eq!(press(&["j"], cx), 1);
        assert_eq!(press(&["x"], cx), 0);
    }

    #[gpui_kit::test]
    fn a_rebound_default_resets_on_its_own(cx: &mut TestAppContext) {
        let (handle, log, deck, _, _) = open(cx, "[]");
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| cx.global_mut::<super::KeymapState>().path = dir.path().join(super::FILE_NAME));
        cx.update(|cx| {
            let live = super::live_bindings(cx);
            let j = live.iter().find(|b| b.action == "orbit::DeckNext" && b.keys == "j").unwrap().clone();
            super::rebind("orbit::DeckNext", &j, "x", cx).unwrap();
            super::add_binding("orbit::DeckNext", "y", cx).unwrap();
            let live = super::live_bindings(cx);
            let x = live.iter().find(|b| b.action == "orbit::DeckNext" && b.keys == "x").unwrap().clone();
            let y = live.iter().find(|b| b.action == "orbit::DeckNext" && b.keys == "y").unwrap().clone();
            assert_eq!(super::replaced_keys("orbit::DeckNext", &x, cx).as_deref(), Some("j"), "x took j's place");
            assert_eq!(super::replaced_keys("orbit::DeckNext", &y, cx), None, "y was added");
            assert_eq!(super::rules_about("orbit::DeckNext", cx), 3);
            // Rebinding x again keeps the pair together.
            super::rebind("orbit::DeckNext", &x, "z", cx).unwrap();
            let z = super::live_bindings(cx).into_iter().find(|b| b.action == "orbit::DeckNext" && b.keys == "z").unwrap();
            assert_eq!(super::replaced_keys("orbit::DeckNext", &z, cx).as_deref(), Some("j"));
            super::reset_binding("orbit::DeckNext", &z, cx).unwrap();
            assert_eq!(super::rules_about("orbit::DeckNext", cx), 1, "y stays");
        });
        cx.update_window(handle, |_, window, cx| {
            deck.focus(window, cx);
            window.render_frame(cx);
            window.press("j", cx);
            window.press("z", cx);
            window.press("y", cx);
        })
        .unwrap();
        assert_eq!(*log.borrow(), vec!["next", "next"], "j is back, z is gone, y still runs it");
    }

    #[gpui_kit::test]
    fn settings_moves_a_binding_elsewhere_and_unassigns_one(cx: &mut TestAppContext) {
        let (handle, log, _, input, _) = open(cx, "[]");
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| cx.global_mut::<super::KeymapState>().path = dir.path().join(super::FILE_NAME));
        cx.update(|cx| {
            let live = super::live_bindings(cx);
            let j = live.iter().find(|b| b.action == "orbit::DeckNext" && b.keys == "j").unwrap().clone();
            let err = super::set_when("orbit::DeckNext", &j, Some("Dekc"), cx).unwrap_err();
            assert!(err.contains("Dekc"), "{err}");
            // j now works anywhere in the workspace, even in a text field.
            let report = super::set_when("orbit::DeckNext", &j, Some("Workspace"), cx).unwrap();
            assert!(report.problems.is_empty(), "{:?}", report.problems);
            let down = super::live_bindings(cx).into_iter().find(|b| b.action == "orbit::DeckNext" && b.keys == "down").unwrap();
            super::unassign("orbit::DeckNext", &down, cx).unwrap();
            assert!(!super::live_bindings(cx).iter().any(|b| b.action == "orbit::DeckNext" && b.keys == "down"));
        });
        cx.update_window(handle, |_, window, cx| {
            input.focus(window, cx);
            window.render_frame(cx);
            window.press("j", cx);
            window.press("down", cx);
        })
        .unwrap();
        assert_eq!(*log.borrow(), vec!["next"], "j moved to the workspace; down is free");
    }

    #[gpui_kit::test]
    fn homes_draft_takes_t3s_picker_keys_and_they_mean_the_same_elsewhere(cx: &mut TestAppContext) {
        open(cx, "[]");
        cx.update(|cx| {
            // Bound by the forge and Orbit's defaults outside the draft.
            cx.bind_keys([gpui_kit::KeyBinding::new(crate::actions::platform("cmd-shift-g", "ctrl-shift-g"), crate::forge::GoPullRequests, crate::actions::IN_WORKSPACE)]);
            let first = |keys: &str, contexts: &str| {
                let stroke = super::parse_stroke(&super::expand_mod(keys)).unwrap();
                let contexts: Vec<gpui_kit::KeyContext> =
                    contexts.split(" > ").map(|c| gpui_kit::KeyContext::parse(c).unwrap()).collect();
                let keymap = cx.key_bindings();
                let keymap = keymap.borrow();
                keymap.bindings_for_input(&[stroke], &contexts).0.first().map(|b| b.action().name().to_owned())
            };
            let draft = "Workspace > Composer draft";
            assert_eq!(first("mod-shift-g", draft).as_deref(), Some("orbit::PickBaseBranch"));
            assert_eq!(first("mod-shift-g", "Workspace > Composer").as_deref(), Some("orbit_forge::GoPullRequests"));
            assert_eq!(first("mod-shift-h", draft).as_deref(), Some("orbit::CycleHost"));
            assert_eq!(first("mod-shift-h", "Workspace").as_deref(), Some("orbit::SearchInFiles"));
            assert_eq!(first("mod-shift-x", draft).as_deref(), Some("orbit::CycleWorkspacePlace"));
            assert_eq!(first("mod-shift-l", draft).as_deref(), Some("orbit::UsePreviousWorktree"));
            assert_eq!(first("mod-[", "Workspace").as_deref(), Some("orbit::GoBack"));
            assert_eq!(first("mod-]", "Workspace").as_deref(), Some("orbit::GoForward"));
            assert_eq!(first("mod-[", "Workspace > Terminal"), None, "the terminal keeps mod+[");
            assert_eq!(first("mod-shift-c", "Workspace > Thread").as_deref(), Some("orbit::CopyReference"));
            assert_eq!(first("mod-shift-c", "Workspace > Terminal"), None, "the terminal keeps its copy key");
        });
    }

    #[gpui_kit::test]
    fn script_rules_run_a_project_target_by_id(cx: &mut TestAppContext) {
        let file = r#"[
            { "key": "mod-shift-t", "command": "script.test.run" },
            { "key": "y", "command": "script.Not An Id.run" },
            { "key": "z", "command": "-script.test.run" },
        ]"#;
        let (handle, log, deck, _, report) = open(cx, file);
        assert_eq!(report.applied, 1);
        assert_eq!(report.problems.len(), 2, "{:?}", report.problems);
        cx.update(|cx| {
            let live = super::live_bindings(cx);
            assert!(live.iter().any(|b| b.action == "script.test.run" && b.user), "listed by its command");
        });
        cx.update_window(handle, |_, window, cx| {
            deck.focus(window, cx);
            window.render_frame(cx);
            window.press(&super::expand_mod("mod-shift-t"), cx);
        })
        .unwrap();
        assert_eq!(*log.borrow(), vec!["script test"]);
    }

    #[gpui_kit::test]
    fn a_changed_file_is_read_once_and_the_defaults_stay(cx: &mut TestAppContext) {
        let (handle, log, deck, _, _) = open(cx, "[]");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(super::FILE_NAME);
        cx.update(|cx| cx.global_mut::<super::KeymapState>().path = path.clone());
        // Saved elsewhere, with a rule that can't apply: the others do.
        std::fs::write(&path, r#"[{ "key": "x", "command": "DeckNext", "when": "Deck" }, { "key": "q", "command": "Nope" }]"#).unwrap();
        cx.update(|cx| {
            let report = super::reload_if_changed(cx).expect("the change is seen");
            assert_eq!((report.applied, report.problems.len()), (1, 1));
            assert_eq!(super::reload_if_changed(cx), None, "read once per change");
        });
        cx.update_window(handle, |_, window, cx| {
            deck.focus(window, cx);
            window.render_frame(cx);
            window.press("x", cx);
            // Defaults are never in the file and always apply under it.
            window.press("j", cx);
        })
        .unwrap();
        assert_eq!(*log.borrow(), vec!["next", "next"]);
    }

    #[gpui_kit::test]
    fn the_users_file_adds_removes_and_reports(cx: &mut TestAppContext) {
        let file = r#"[
            { "key": "x", "command": "DeckNext", "when": "Deck && !Input" },
            { "key": "j", "command": "-orbit::DeckNext" },
            { "key": "y", "command": "orbit::NoSuchThing" },
            { "key": "z", "command": "DeckNext", "when": "Dek" },
        ]"#;
        let (handle, log, deck, _, report) = open(cx, file);
        assert_eq!(report.applied, 2);
        assert_eq!(report.problems.len(), 2, "{:?}", report.problems);
        cx.update_window(handle, |_, window, cx| {
            deck.focus(window, cx);
            window.render_frame(cx);
            window.press("j", cx);
            window.press("x", cx);
        })
        .unwrap();
        assert_eq!(*log.borrow(), vec!["next"], "j was unbound and x took its place");
    }
}
