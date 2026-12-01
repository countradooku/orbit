//! Editing agent instances in the settings: a preset becomes a configured
//! instance on its first change and goes back to being a preset when the
//! change is undone; a custom ACP agent is added from a short dialog and
//! removed after a confirmation.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_core::provider::presets;
use orbit_proto::*;

use super::{get, nav, update};

/// The instance `id` as Orbit runs it: configured, else its preset.
pub(super) fn effective(configured: &[ProviderInstance], id: &str) -> Option<ProviderInstance> {
    configured.iter().find(|i| i.id == id).cloned().or_else(|| preset(id))
}

/// The preset with `id` (a built-in runtime, a known ACP agent or a
/// plugin's agent).
pub(super) fn preset(id: &str) -> Option<ProviderInstance> {
    presets::all().into_iter().map(|p| p.instance).find(|i| i.id == id)
}

/// Edits instance `id`: its configured entry, made from its preset on the
/// first edit. An entry that ends equal to its preset is dropped, so a
/// preset nobody changed is never stored.
pub(super) fn edit_instance(settings: &mut Settings, id: &str, edit: impl FnOnce(&mut ProviderInstance)) {
    let preset = preset(id);
    let list = &mut settings.agents.instances;
    let at = list.iter().position(|i| i.id == id);
    let Some(mut instance) = at.map(|ix| list[ix].clone()).or_else(|| preset.clone()) else { return };
    edit(&mut instance);
    let same = preset.as_ref() == Some(&instance);
    match (at, same) {
        (Some(ix), true) => {
            list.remove(ix);
        }
        (Some(ix), false) => list[ix] = instance,
        (None, false) => list.push(instance),
        (None, true) => {}
    }
}

/// Whether a preset's configured entry changes more than whether it is on.
pub(super) fn differs_from_preset(instance: &ProviderInstance) -> bool {
    preset(&instance.id).is_some_and(|p| ProviderInstance { enabled: p.enabled, ..instance.clone() } != p)
}

/// An id for a new instance named `name`: its letters and digits in lower
/// case, words joined by `-`, starting with a letter, and unique.
pub(super) fn new_instance_id(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut slug = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug = slug.trim_end_matches('-').chars().take(48).collect::<String>().trim_end_matches('-').to_owned();
    if !slug.starts_with(|c: char| c.is_ascii_alphabetic()) {
        slug = if slug.is_empty() { "agent".to_owned() } else { format!("agent-{slug}") };
    }
    if !taken(&slug) {
        return slug;
    }
    (2..).map(|n| format!("{slug}-{n}")).find(|id| !taken(id)).expect("some suffix is free")
}

/// Whether `id` is used: configured, a preset, or a runtime's built-in id.
pub(super) fn id_taken(configured: &[ProviderInstance], id: &str) -> bool {
    configured.iter().any(|i| i.id == id) || preset(id).is_some() || ProviderKind::ALL.iter().any(|k| k.id() == id)
}

/// A command line's arguments: split at spaces, with `"…"` or `'…'`
/// keeping spaces in one argument.
pub(super) fn split_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(current);
    }
    out
}

/// The inverse of [`split_args`]: arguments with spaces or quotes are
/// quoted.
pub(super) fn join_args(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if !a.is_empty() && !a.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'') {
                a.clone()
            } else if a.contains('"') {
                format!("'{a}'")
            } else {
                format!("\"{a}\"")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Asks for a custom ACP agent's name, program and arguments, then adds it
/// and scrolls to its card.
pub(super) fn add_custom_agent(window: &mut Window, cx: &mut App) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("My agent"));
    let program = cx.new(|cx| InputState::new(window, cx).placeholder("my-agent or /path/to/my-agent"));
    let args = cx.new(|cx| InputState::new(window, cx).placeholder("acp"));
    let focus = name.read(cx).focus_handle(cx);
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (name, program, args) = (name.clone(), program.clone(), args.clone());
        let theme = cx.theme().clone();
        let typed = name.read(cx).value().trim().to_owned();
        let id = (!typed.is_empty()).then(|| new_instance_id(&typed, |id| id_taken(&get(cx).agents.instances, id)));
        // Both are needed: Add waits for them rather than doing nothing.
        let ready = !typed.is_empty() && !program.read(cx).value().trim().is_empty();
        let field = |label: &'static str, input: &Entity<InputState>, help: Option<String>| {
            v_flex()
                .gap_1p5()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
                .child(Input::new(input))
                .when_some(help, |el, help| el.child(div().text_xs().text_color(theme.muted_foreground).child(help)))
        };
        dialog
            .title("Add a custom agent")
            .w(px(480.))
            .child(
                v_flex()
                    .gap_3()
                    .child(field(
                        "Name",
                        &name,
                        Some(match &id {
                            Some(id) => format!("Shown in the model picker. Its ID is {id}."),
                            None => "Shown in the model picker.".to_owned(),
                        }),
                    ))
                    .child(field("Program", &program, Some("A path, or a name Orbit finds on PATH.".into())))
                    .child(field(
                        "Arguments",
                        &args,
                        Some("What makes it speak the Agent Client Protocol on standard input and output, such as acp or --experimental-acp.".into()),
                    )),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("add-agent").primary().label("Add agent").disabled(!ready))),
            )
            .on_ok(move |_, window, cx| {
                let name = name.read(cx).value().trim().to_owned();
                let binary = program.read(cx).value().trim().to_owned();
                if name.is_empty() || binary.is_empty() {
                    return false;
                }
                let id = new_instance_id(&name, |id| id_taken(&get(cx).agents.instances, id));
                let instance = ProviderInstance {
                    id,
                    kind: ProviderKind::Acp,
                    name: name.clone(),
                    enabled: true,
                    binary,
                    args: split_args(&args.read(cx).value()),
                    ..Default::default()
                };
                update(cx, |s| s.agents.instances.push(instance));
                super::open_at(format!("{}/{name}", nav::AGENTS), window, cx);
                true
            })
    });
    window.focus(&focus, cx);
}

/// Removes a configured instance after asking: its custom models and
/// secrets go with it (the engine deletes them).
pub(super) fn confirm_remove(id: String, name: String, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let id = id.clone();
        alert
            .title(format!("Remove “{name}”?"))
            .description(
                "Its settings, custom models and secret variables are deleted. Threads that ran on it need another agent to continue.",
            )
            .confirm()
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                update(cx, |s| s.agents.instances.retain(|i| i.id != id));
                true
            })
    });
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would bring in `gpui_kit::test` in place of `#[test]`.
    use super::{differs_from_preset, edit_instance, effective, join_args, new_instance_id, split_args};
    use orbit_proto::{ProviderInstance, ProviderKind, Settings, is_instance_id};

    #[test]
    fn arguments_split_at_spaces_and_keep_quoted_ones_whole() {
        assert_eq!(split_args("  --experimental-acp  "), ["--experimental-acp"]);
        assert_eq!(split_args(r#"agent stdio --name "two words" '' x"#), ["agent", "stdio", "--name", "two words", "", "x"]);
        assert!(split_args("   ").is_empty());
        for args in [vec!["a".to_owned(), "b c".into(), String::new(), r#"say "hi""#.into()], vec![]] {
            assert_eq!(split_args(&join_args(&args)), args);
        }
    }

    #[test]
    fn new_ids_come_from_the_name_and_are_unique() {
        let taken = |id: &str| ["my-agent", "my-agent-2", "claude"].contains(&id);
        assert_eq!(new_instance_id("  My Agent! ", taken), "my-agent-3");
        assert_eq!(new_instance_id("Claude", taken), "claude-2");
        assert_eq!(new_instance_id("42", taken), "agent-42");
        assert_eq!(new_instance_id("✨", taken), "agent");
        assert!(is_instance_id(&new_instance_id(&"x".repeat(100), taken)));
    }

    #[test]
    fn a_preset_is_stored_only_while_it_differs() {
        let mut s = Settings::default();
        edit_instance(&mut s, "gemini", |i| i.args = vec!["--acp".into()]);
        assert_eq!(s.agents.instances.len(), 1);
        assert!(differs_from_preset(&s.agents.instances[0]));
        edit_instance(&mut s, "gemini", |i| i.args = vec!["--experimental-acp".into()]);
        assert!(s.agents.instances.is_empty(), "back to the preset: nothing stored");

        // Switching a built-in agent off stores just that.
        edit_instance(&mut s, "codex", |i| i.enabled = false);
        assert_eq!(s.agents.instances, [ProviderInstance { id: "codex".into(), kind: ProviderKind::Codex, ..Default::default() }]);
        assert!(!differs_from_preset(&s.agents.instances[0]));
        assert_eq!(s.clone().sanitized(), s);
        edit_instance(&mut s, "codex", |i| i.enabled = true);
        assert!(s.agents.instances.is_empty());

        // An unknown id is left alone; a custom one is edited in place.
        edit_instance(&mut s, "nobody", |i| i.enabled = false);
        assert!(s.agents.instances.is_empty());
        s.agents.instances.push(ProviderInstance { id: "mine".into(), kind: ProviderKind::Acp, enabled: true, ..Default::default() });
        edit_instance(&mut s, "mine", |i| i.binary = "mine-acp".into());
        assert_eq!(effective(&s.agents.instances, "mine").unwrap().binary, "mine-acp");
    }
}
