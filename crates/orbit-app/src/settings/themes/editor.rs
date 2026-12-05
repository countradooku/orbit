//! The theme editor: a sheet beside Settings that makes or changes one of
//! this computer's themes, shown in every window as it changes.
//!
//! **Simple** is two colors: pick a background and an accent, and every
//! other role is solved for readable contrast ([`super::contrast::derive`]).
//! **Advanced** lists every role GPUI Kit's theme file has, in families,
//! with a filter; selecting one edits it.
//!
//! **Inspect.** GPUI does not record which theme role painted a pixel, so
//! inspecting the live window is not possible. The editor draws a sample of
//! Orbit's parts instead, each tagged with the roles that color it: with
//! Inspect on, clicking a part lists its roles in Advanced, and pointing at
//! a role there outlines the parts it colors.
//!
//! Nothing is written until Save. Cancel, Escape, the sheet's close button
//! and the editor's own key (mod+alt+shift+t) leave it: at once when
//! nothing changed, else after asking "Discard changes to …?"
//! ([`request_close`]). Leaving puts the stored theme back.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState, ColorSelect};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Colorize as _, Disableable as _, Icon, IconName, Placement, Selectable as _, Sizable as _, ThemeConfig, ThemeSet, WindowExt as _, h_flex, try_parse_color, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::contrast::{self, Rgb};
use super::family::{Family, Source};
use super::{custom, roles};
use crate::assets::Lucide;
use crate::theme::{self, Preview};
use gpui_kit::base::actions::Cancel;
use crate::ui::NamedTooltip as _;

/// One theme of the family being edited.
struct Draft {
    /// Its name within the family ("Light", "Mocha").
    label: SharedString,
    theme: ThemeConfig,
    /// Simple mode's two colors.
    background: Rgb,
    accent: Rgb,
}

impl Draft {
    fn new(label: SharedString, theme: ThemeConfig) -> Self {
        let read = |key: &str, fallback: Rgb| custom::color(&theme, key).and_then(|c| to_rgb(&c)).unwrap_or(fallback);
        let dark = theme.mode.is_dark();
        let background = read("background", if dark { Rgb::new(0.07, 0.075, 0.094) } else { Rgb::WHITE });
        let accent = read("primary.background", Rgb::new(0.36, 0.31, 0.94));
        Self { label, theme, background, accent }
    }
}

/// Any color a theme file holds (`#hex`, `hsl(…)`, a named color) in sRGB.
fn to_rgb(text: &str) -> Option<Rgb> {
    Rgb::parse_hex(text).or_else(|| {
        let rgba = try_parse_color(text).ok()?.to_rgb();
        Some(Rgb { r: rgba.r, g: rgba.g, b: rgba.b, a: rgba.a })
    })
}

fn to_hsla(rgb: Rgb) -> Hsla {
    Hsla::from(Rgba { r: rgb.r, g: rgb.g, b: rgb.b, a: rgb.a })
}

/// What opening the editor starts from.
enum Seed {
    /// A new family from the themes in use.
    New,
    /// An unsaved copy of a family.
    Copy(Family),
    /// One of this computer's files.
    Edit(Family, PathBuf),
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Simple,
    Advanced,
}

pub struct ThemeEditor {
    /// The file being changed; `None` until a new family is saved.
    path: Option<PathBuf>,
    /// The names the edited file's themes had, so the settings follow a
    /// rename.
    original: Vec<SharedString>,
    name: Entity<InputState>,
    drafts: Vec<Draft>,
    active: usize,
    mode: Mode,
    filter: Entity<InputState>,
    background: Entity<ColorPickerState>,
    accent: Entity<ColorPickerState>,
    /// The role Advanced edits, and its picker.
    role: Option<&'static str>,
    role_picker: Entity<ColorPickerState>,
    inspecting: bool,
    /// Roles a click in the sample found.
    inspected: Vec<&'static str>,
    /// The role the pointer is on in the list: its parts are outlined.
    pointed: Option<&'static str>,
    error: Option<SharedString>,
    /// Holds keyboard focus inside the sheet, so Escape, the close button
    /// and the editor's key reach [`ThemeEditor::request_close`] first.
    focus: FocusHandle,
    /// The name and themes as opened, to tell whether anything changed.
    opened: String,
    /// The discard question is showing.
    asking: bool,
    _subs: Vec<Subscription>,
}

/// The editor open now, for the debug start.
struct Open(WeakEntity<ThemeEditor>);

impl Global for Open {}

pub fn open_new(window: &mut Window, cx: &mut App) {
    open(Seed::New, window, cx);
}

pub fn open_copy(family: &Family, window: &mut Window, cx: &mut App) {
    open(Seed::Copy(family.clone()), window, cx);
}

pub fn open_edit(family: &Family, window: &mut Window, cx: &mut App) {
    match &family.source {
        Source::Custom(path) => open(Seed::Edit(family.clone(), path.clone()), window, cx),
        _ => open_copy(family, window, cx),
    }
}

/// Debug builds: shows Advanced in the open editor.
pub fn debug_advanced(window: &mut Window, cx: &mut App) {
    if let Some(editor) = cx.try_global::<Open>().and_then(|o| o.0.upgrade()) {
        editor.update(cx, |editor, cx| {
            editor.mode = Mode::Advanced;
            editor.select_role("primary.background", window, cx);
        });
    }
}

fn open(seed: Seed, window: &mut Window, cx: &mut App) {
    let title = match &seed {
        Seed::New => "New theme",
        Seed::Copy(_) => "Duplicate theme",
        Seed::Edit(..) => "Edit theme",
    };
    let editor = cx.new(|cx| ThemeEditor::new(seed, window, cx));
    cx.set_global(Open(editor.downgrade()));
    editor.update(cx, |editor, cx| editor.show(cx));
    let focus = editor.read(cx).focus.clone();
    window.open_sheet_at(Placement::Right, cx, move |sheet, _, cx| {
        let (save, cancel, escape) = (editor.clone(), editor.clone(), editor.clone());
        let can_save = editor.read(cx).error.is_none();
        let dirty = editor.read(cx).dirty(cx);
        sheet
            .size(rems(30.))
            .resizable(true)
            // A click beside the sheet would drop unsaved changes unasked.
            .overlay_closable(!dirty)
            .title(h_flex().gap_2().child(Icon::new(Lucide::Paintbrush).small()).child(title))
            .child(editor.clone())
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    // Escape on a footer button asks too.
                    .on_action(move |_: &Cancel, window, cx| escape.update(cx, |editor, cx| editor.request_close(window, cx)))
                    .child(Button::new("theme-editor-cancel").label("Cancel").on_click(move |_, window, cx| {
                        cancel.update(cx, |editor, cx| editor.request_close(window, cx));
                    }))
                    .child(Button::new("theme-editor-save").primary().label("Save").disabled(!can_save).on_click(move |_, window, cx| {
                        save.update(cx, |editor, cx| editor.save(window, cx));
                    })),
            )
            .on_close(|_, _, cx| {
                cx.remove_global::<Open>();
                theme::end_preview(cx);
            })
    });
    // Focus inside the sheet, under the sheet's own, so the editor hears
    // Escape before the sheet closes on it.
    window.defer(cx, move |window, cx| focus.focus(window, cx));
}

/// Leaves the editor: at once when nothing changed, else after asking.
pub fn request_close(window: &mut Window, cx: &mut App) {
    match cx.try_global::<Open>().and_then(|o| o.0.upgrade()) {
        Some(editor) => editor.update(cx, |editor, cx| editor.request_close(window, cx)),
        None => close(window, cx),
    }
}

/// Whether the editor is open (its sheet holds it while it is).
pub fn is_open(cx: &App) -> bool {
    cx.try_global::<Open>().is_some_and(|o| o.0.upgrade().is_some())
}

/// Leaves the editor without saving.
pub fn close(window: &mut Window, cx: &mut App) {
    if cx.has_global::<Open>() {
        cx.remove_global::<Open>();
    }
    theme::end_preview(cx);
    window.close_sheet(cx);
}

/// The discard question's title, naming the theme as its field says now.
fn discard_title(name: &str) -> String {
    if name.trim().is_empty() { "Discard changes to this theme?".to_owned() } else { format!("Discard changes to “{}”?", name.trim()) }
}

/// The theme a mode stored as `stored` uses after a save: when it was one
/// of the edited file's themes (`original`, in the order of `saved`), the
/// same theme under its saved name, or, when that one changed mode, the
/// file's first theme of the mode. `None` leaves the setting alone.
fn follow(original: &[SharedString], saved: &[ThemeConfig], stored: &str, dark: bool) -> Option<String> {
    let ix = original.iter().position(|o| o.as_ref() == stored)?;
    match saved.get(ix) {
        Some(theme) if theme.mode.is_dark() == dark => Some(theme.name.to_string()),
        _ => saved.iter().find(|t| t.mode.is_dark() == dark).map(|t| t.name.to_string()),
    }
}

impl ThemeEditor {
    fn new(seed: Seed, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let taken = super::name_taken(cx);
        let (path, name, drafts): (Option<PathBuf>, String, Vec<Draft>) = match seed {
            Seed::New => {
                let a = super::super::get(cx).appearance.clone();
                let base = |stored: &str, dark: bool| theme::find(&theme::resolve(stored, dark, cx), cx);
                let mut drafts = Vec::new();
                for (label, theme) in [("Light", base(&a.light_theme, false)), ("Dark", base(&a.dark_theme, true))] {
                    if let Some(theme) = theme {
                        drafts.push(Draft::new(label.into(), (*theme).clone()));
                    }
                }
                (None, custom::unique_name("My theme", &taken), drafts)
            }
            Seed::Copy(family) => {
                let set = custom::duplicate(&family, &taken);
                let drafts = family.variants.iter().zip(set.themes).map(|(v, t)| Draft::new(v.label.clone(), t)).collect();
                (None, set.name.to_string(), drafts)
            }
            Seed::Edit(family, path) => {
                let drafts = family.variants.iter().map(|v| Draft::new(v.label.clone(), (*v.theme).clone())).collect();
                (Some(path), family.name.to_string(), drafts)
            }
        };
        let original = if path.is_some() { drafts.iter().map(|d| d.theme.name.clone()).collect() } else { Vec::new() };
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Theme name").default_value(name));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter colors"));
        // The variant of the mode showing comes first: what the window shows
        // stays in the same mode when the editor opens.
        let showing_dark = cx.theme().mode.is_dark();
        let active = drafts.iter().position(|d| d.theme.mode.is_dark() == showing_dark).unwrap_or(0);
        let first = drafts.get(active);
        let background = cx.new(|cx| {
            let state = ColorPickerState::new(window, cx);
            match first {
                Some(d) => state.default_value(to_hsla(d.background)),
                None => state,
            }
        });
        let accent = cx.new(|cx| {
            let state = ColorPickerState::new(window, cx);
            match first {
                Some(d) => state.default_value(to_hsla(d.accent)),
                None => state,
            }
        });
        let role_picker = cx.new(|cx| ColorPickerState::new(window, cx));
        let subs = vec![
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.check(cx);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&background, window, |this, _, event: &ColorPickerEvent, _, cx| {
                let ColorPickerEvent::Change(Some(color)) = event else { return };
                let rgba = color.to_rgb();
                if let Some(draft) = this.drafts.get_mut(this.active) {
                    draft.background = Rgb { r: rgba.r, g: rgba.g, b: rgba.b, a: 1. };
                }
                this.derive(cx);
            }),
            cx.subscribe_in(&accent, window, |this, _, event: &ColorPickerEvent, _, cx| {
                let ColorPickerEvent::Change(Some(color)) = event else { return };
                let rgba = color.to_rgb();
                if let Some(draft) = this.drafts.get_mut(this.active) {
                    draft.accent = Rgb { r: rgba.r, g: rgba.g, b: rgba.b, a: rgba.a };
                }
                this.derive(cx);
            }),
            cx.subscribe_in(&role_picker, window, |this, _, event: &ColorPickerEvent, _, cx| {
                let ColorPickerEvent::Change(color) = event;
                let Some(role) = this.role else { return };
                let value = color.map(|c| c.to_hex());
                if let Some(draft) = this.drafts.get_mut(this.active) {
                    custom::set_colors(&mut draft.theme, [(role, value)]);
                }
                this.show(cx);
            }),
        ];
        let mut editor = Self {
            path,
            original,
            name,
            drafts,
            active,
            mode: Mode::Simple,
            filter,
            background,
            accent,
            role: None,
            role_picker,
            inspecting: false,
            inspected: Vec::new(),
            pointed: None,
            error: None,
            focus: cx.focus_handle(),
            opened: String::new(),
            asking: false,
            _subs: subs,
        };
        editor.check(cx);
        editor.opened = editor.snapshot(cx);
        editor
    }

    /// The name and every theme as they are now, to compare.
    fn snapshot(&self, cx: &App) -> String {
        let mut out = self.name.read(cx).value().trim().to_owned();
        for draft in &self.drafts {
            out.push('\n');
            out.push_str(&sonic_rs::to_string(&draft.theme).unwrap_or_default());
        }
        out
    }

    /// Something was changed since the editor opened.
    fn dirty(&self, cx: &App) -> bool {
        self.snapshot(cx) != self.opened
    }

    /// Cancel, Escape, the close button or the editor's key: closes at
    /// once when nothing changed, else asks first.
    fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dirty(cx) {
            close(window, cx);
            return;
        }
        if std::mem::replace(&mut self.asking, true) {
            return;
        }
        let name = self.name.read(cx).value().trim().to_owned();
        let title: SharedString = discard_title(&name).into();
        let this = cx.weak_entity();
        let focus = self.focus.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, focus) = (this.clone(), focus.clone());
            alert
                .title(title.clone())
                .description("None of the edits are saved yet.")
                .confirm()
                .ok_text("Discard")
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .cancel_text("Keep editing")
                .on_ok(|_, window, cx| {
                    // Once the question is gone.
                    window.defer(cx, close);
                    true
                })
                // However it goes (Discard, Keep editing, Escape), the
                // next request asks again; kept, the keys are back in the
                // editor.
                .on_close(move |_, window, cx| {
                    let _ = this.update(cx, |this, _| this.asking = false);
                    let focus = focus.clone();
                    window.defer(cx, move |window, cx| {
                        if is_open(cx) {
                            focus.focus(window, cx);
                        }
                    });
                })
        });
    }

    /// Shows the theme being edited in every window.
    fn show(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = self.drafts.get(self.active) {
            theme::preview(Preview::of(Rc::new(draft.theme.clone())), cx);
        }
        cx.notify();
    }

    /// Simple mode: every role from the background and the accent. The
    /// mode follows the background.
    fn derive(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.drafts.get_mut(self.active) else { return };
        let roles = contrast::derive(draft.background, draft.accent);
        custom::set_colors(&mut draft.theme, roles.iter().map(|(k, c)| (*k, Some(c.hex()))));
        draft.theme.mode = if contrast::is_dark(draft.background) { gpui_kit::component::ThemeMode::Dark } else { gpui_kit::component::ThemeMode::Light };
        self.show(cx);
    }

    fn select_variant(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.drafts.len() || ix == self.active {
            return;
        }
        self.active = ix;
        let (bg, accent) = (to_hsla(self.drafts[ix].background), to_hsla(self.drafts[ix].accent));
        self.background.update(cx, |s, cx| s.set_value(bg, window, cx));
        self.accent.update(cx, |s, cx| s.set_value(accent, window, cx));
        self.sync_role_picker(window, cx);
        self.show(cx);
    }

    fn select_role(&mut self, role: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.role = Some(role);
        self.sync_role_picker(window, cx);
        cx.notify();
    }

    fn sync_role_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.role.and_then(|r| self.drafts.get(self.active).and_then(|d| custom::color(&d.theme, r)));
        let color = value.and_then(|v| try_parse_color(&v).ok());
        self.role_picker.update(cx, |s, cx| match color {
            Some(c) => s.set_value(c, window, cx),
            None => s.clear_value(window, cx),
        });
    }

    /// The family's name and its themes' names, or what is wrong with them.
    fn names(&self, cx: &App) -> Result<(String, Vec<String>), String> {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return Err("Give the theme a name.".into());
        }
        let names: Vec<String> =
            if self.drafts.len() == 1 { vec![name.clone()] } else { self.drafts.iter().map(|d| format!("{name} {}", d.label)).collect() };
        let taken = super::name_taken(cx);
        let own = |n: &str| self.original.iter().any(|o| o.eq_ignore_ascii_case(n)) || self.own_family(n, cx);
        if let Some(clash) = std::iter::once(&name).chain(names.iter()).find(|n| taken(n) && !own(n)) {
            return Err(format!("“{clash}” is taken by another theme."));
        }
        Ok((name, names))
    }

    /// Whether `name` is the edited file's own family name.
    fn own_family(&self, name: &str, cx: &App) -> bool {
        let Some(path) = &self.path else { return false };
        theme::custom(cx).iter().any(|f| &f.path == path && f.name.eq_ignore_ascii_case(name))
    }

    fn check(&mut self, cx: &App) {
        self.error = self.names(cx).err().map(Into::into);
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (name, names) = match self.names(cx) {
            Ok(found) => found,
            Err(err) => {
                self.error = Some(err.into());
                cx.notify();
                return;
            }
        };
        let mut set = ThemeSet::default();
        set.name = name.clone().into();
        set.themes = self
            .drafts
            .iter()
            .zip(&names)
            .map(|(d, n)| {
                let mut theme = d.theme.clone();
                theme.name = n.clone().into();
                theme.is_default = false;
                theme
            })
            .collect();
        let path = self.path.clone().unwrap_or_else(|| custom::free_path(&theme::custom_dir(cx), &name));
        if let Err(err) = custom::write(&path, &set) {
            self.error = Some(err.into());
            cx.notify();
            return;
        }
        theme::reload_custom(cx);
        let a = super::super::get(cx).appearance.clone();
        let pick = |dark: bool| set.themes.iter().find(|t| t.mode.is_dark() == dark).map(|t| t.name.to_string());
        if self.path.is_some() {
            // Modes that used the edited themes follow them (a rename, or a
            // variant that changed mode).
            let light = follow(&self.original, &set.themes, &a.light_theme, false);
            let dark = follow(&self.original, &set.themes, &a.dark_theme, true);
            super::store(light.as_deref(), dark.as_deref(), cx);
        } else {
            // A new theme is put to use for the modes it has.
            super::store(pick(false).as_deref(), pick(true).as_deref(), cx);
        }
        self.path = Some(path);
        window.push_notification(Notification::success(format!("Saved “{name}”.")), cx);
        close(window, cx);
    }

    // ── Drawing ──────────────────────────────────────────────────────────

    fn variant_tabs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.drafts.len() < 2 {
            return None;
        }
        let this = cx.weak_entity();
        Some(
            ButtonGroup::new("theme-editor-variants")
                .outline()
                .small()
                .children(self.drafts.iter().enumerate().map(|(ix, d)| {
                    let icon = if d.theme.mode.is_dark() { IconName::Moon } else { IconName::Sun };
                    Button::new(("theme-editor-variant", ix)).icon(icon).label(d.label.clone()).selected(ix == self.active)
                }))
                .on_click(move |picked: &Vec<usize>, window, cx| {
                    if let Some(&ix) = picked.first() {
                        let _ = this.update(cx, |this, cx| this.select_variant(ix, window, cx));
                    }
                })
                .into_any_element(),
        )
    }

    fn mode_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        ButtonGroup::new("theme-editor-mode")
            .outline()
            .small()
            .child(Button::new("theme-editor-simple").label("Simple").selected(self.mode == Mode::Simple))
            .child(Button::new("theme-editor-advanced").label("Advanced").selected(self.mode == Mode::Advanced))
            .on_click(move |picked: &Vec<usize>, _, cx| {
                if let Some(&ix) = picked.first() {
                    let _ = this.update(cx, |this, cx| {
                        this.mode = if ix == 0 { Mode::Simple } else { Mode::Advanced };
                        cx.notify();
                    });
                }
            })
            .into_any_element()
    }

    fn simple(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let ratios = self.drafts.get(self.active).map(|d| {
            let get = |k: &str| custom::color(&d.theme, k).and_then(|c| to_rgb(&c));
            let ratio = |text: &str, on: &str| match (get(text), get(on)) {
                (Some(t), Some(s)) => format!("{:.1}:1", contrast::contrast(t.over(s), s)),
                _ => "–".into(),
            };
            format!(
                "Text {} · Muted text {} · Text on accent {}",
                ratio("foreground", "background"),
                ratio("muted.foreground", "background"),
                ratio("primary.foreground", "primary.background")
            )
        });
        let field = |label: &'static str, picker: &Entity<ColorPickerState>| {
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(label))
                .child(ColorSelect::new(picker).small())
        };
        v_flex()
            .gap_2()
            .child(h_flex().gap_3().child(field("Background", &self.background)).child(field("Accent", &self.accent)))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Every other color is solved from these two, so text keeps at least 7:1 contrast and the rest 4.5:1."),
            )
            .when_some(ratios, |el, r| el.child(div().text_xs().text_color(theme.muted_foreground).child(r)))
            .into_any_element()
    }

    fn advanced(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let query = self.filter.read(cx).value().to_string();
        let Some(draft) = self.drafts.get(self.active) else { return div().into_any_element() };
        let values = sonic_rs::to_value(&draft.theme.colors).unwrap_or_default();
        let value_of = |key: &str| -> Option<String> {
            use sonic_rs::JsonValueTrait as _;
            values.get(key).and_then(|v| v.as_str()).map(str::to_owned)
        };
        let mut families = roles::families(|k| roles::matches(k, &query));
        if !self.inspected.is_empty() && query.trim().is_empty() {
            families.insert(0, roles::RoleFamily { name: "Inspected", roles: self.inspected.clone() });
        }
        let editing = self.role.map(|role| {
            h_flex()
                .gap_2()
                .p_2()
                .rounded(theme.radius)
                .bg(theme.muted)
                .child(div().flex_1().min_w_0().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(roles::label(role)))
                .child(div().w(rems(10.)).child(ColorSelect::new(&self.role_picker).small().placeholder("Default")))
                .child(
                    Button::new("theme-editor-clear")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(Lucide::Undo2))
                        .named_tooltip("Use GPUI Kit's default")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(draft) = this.drafts.get_mut(this.active) {
                                custom::set_colors(&mut draft.theme, [(role, None)]);
                            }
                            this.sync_role_picker(window, cx);
                            this.show(cx);
                        })),
                )
        });
        let mut list = v_flex().gap_3();
        for family in families {
            let mut rows = v_flex().gap_0p5();
            for role in family.roles {
                let value = value_of(role);
                let color = value.as_deref().and_then(|v| try_parse_color(v).ok());
                let selected = self.role == Some(role);
                let swatch = div()
                    .size_4()
                    .flex_none()
                    .rounded(theme.radius_tokens().sm)
                    .border_1()
                    .border_color(theme.border)
                    .map(|el| match color {
                        Some(c) => el.bg(c),
                        None => el.bg(theme.background),
                    });
                // A tab stop: Enter or Space selects the role, as a click does.
                let id = SharedString::from(format!("theme-role:{}:{role}", family.name));
                let focus = crate::ui::row_focus(id.clone(), window, cx);
                let this = cx.weak_entity();
                let activate = move |window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| this.select_role(role, window, cx));
                };
                let row = h_flex()
                    .id(id)
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .when(selected, |el| el.bg(theme.list_active))
                    .hover(|el| el.bg(theme.list_hover))
                    .child(swatch)
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(roles::label(role)))
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(value.unwrap_or_else(|| "default".into())),
                    )
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        let now = if *hovered { Some(role) } else { this.pointed.filter(|p| *p != role) };
                        if now != this.pointed {
                            this.pointed = now;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| this.select_role(role, window, cx)));
                rows = rows.child(crate::ui::focusable_row(row, &focus, activate, &theme));
            }
            list = list.child(
                v_flex()
                    .gap_1()
                    .child(div().px_2().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(family.name))
                    .child(rows),
            );
        }
        v_flex()
            .gap_2()
            .child(Input::new(&self.filter).small().prefix(Icon::new(IconName::Search).xsmall().text_color(theme.muted_foreground)))
            .children(editing)
            .child(list)
            .into_any_element()
    }

    /// Orbit's parts in the theme being edited (the window shows it, so the
    /// sample reads `cx.theme()`), each tagged with the roles that color it.
    fn sample(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let inspecting = self.inspecting;
        let pointed = self.pointed;
        let part = |id: &'static str, parts: &'static [&'static str], el: Div, cx: &mut Context<Self>| {
            let lit = pointed.is_some_and(|p| parts.contains(&p));
            // No `relative()`: the popover part is placed absolutely, and an
            // absolute outline needs no positioned parent.
            el.id(id)
                .when(lit, |el| el.child(div().absolute().inset_0().rounded(theme.radius_tokens().sm).border_2().border_color(theme.ring)))
                .when(inspecting, |el| {
                    el.hover(|el| el.opacity(0.85)).on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.inspected = parts.to_vec();
                        this.mode = Mode::Advanced;
                        this.select_role(parts[0], window, cx);
                    }))
                })
        };
        let line = |w: f32, color: Hsla| div().h_1p5().w(relative(w)).rounded_full().bg(color);
        let sidebar = part(
            "sample-sidebar",
            &["sidebar.background", "sidebar.foreground", "sidebar.border"],
            v_flex().w(relative(0.3)).h_full().gap_1().p_1p5().bg(theme.sidebar).border_r_1().border_color(theme.sidebar_border),
            cx,
        )
        .child(part("sample-row-selected", &["list.active.background", "sidebar.foreground"], div().px_1().py_0p5().rounded_sm().bg(theme.list_active).text_xs().text_color(theme.sidebar_foreground).child("Thread"), cx))
        .child(part("sample-row-hover", &["accent.background", "accent.foreground"], div().px_1().py_0p5().rounded_sm().bg(theme.accent).text_xs().text_color(theme.accent_foreground).child("Hovered"), cx))
        .child(div().px_1().text_xs().text_color(theme.sidebar_foreground).child("Another"));
        let buttons = h_flex()
            .gap_1()
            .child(part("sample-primary", &["primary.background", "primary.foreground"], div().px_2().py_0p5().rounded(theme.radius).bg(theme.primary).text_xs().text_color(theme.primary_foreground).child("Send"), cx))
            .child(part("sample-secondary", &["secondary.background", "secondary.foreground"], div().px_2().py_0p5().rounded(theme.radius).bg(theme.secondary).text_xs().text_color(theme.secondary_foreground).child("Cancel"), cx))
            .child(part("sample-link", &["link"], div().text_xs().text_color(theme.link).child("Link"), cx));
        let chip = |id: &'static str, parts: &'static [&'static str], fill: Hsla, text: Hsla, label: &'static str, cx: &mut Context<Self>| {
            part(id, parts, div().px_1().rounded_sm().bg(fill).text_xs().text_color(text).child(label), cx)
        };
        let chips = h_flex()
            .gap_1()
            .child(chip("sample-danger", &["danger.background", "danger.foreground"], theme.danger, theme.danger_foreground, "Failed", cx))
            .child(chip("sample-warning", &["warning.background", "warning.foreground"], theme.warning, theme.warning_foreground, "Waiting", cx))
            .child(chip("sample-success", &["success.background", "success.foreground"], theme.success, theme.success_foreground, "Done", cx))
            .child(chip("sample-info", &["info.background", "info.foreground"], theme.info, theme.info_foreground, "Note", cx));
        let input = part(
            "sample-input",
            &["input.border", "muted.foreground"],
            div().w_full().px_1p5().py_0p5().rounded(theme.radius).border_1().border_color(theme.input).text_xs().text_color(theme.muted_foreground).child("Ask anything…"),
            cx,
        );
        let popover = part(
            "sample-popover",
            &["popover.background", "popover.foreground", "border"],
            v_flex().absolute().top_2().right_2().w(relative(0.26)).p_1p5().gap_1().rounded(theme.radius).bg(theme.popover).border_1().border_color(theme.border).text_xs().text_color(theme.popover_foreground).child("Menu").child(line(0.8, theme.muted_foreground.opacity(0.5))),
            cx,
        );
        let main = part(
            "sample-page",
            &["background", "foreground", "border"],
            v_flex().flex_1().min_w_0().h_full().p_2().gap_1p5().items_start().bg(theme.background).text_color(theme.foreground),
            cx,
        )
        .child(div().text_xs().font_weight(FontWeight::MEDIUM).child("Fix the flaky test"))
        .child(part("sample-muted", &["muted.foreground", "muted.background"], div().px_1().rounded_sm().bg(theme.muted).text_xs().text_color(theme.muted_foreground).child("2 files changed"), cx))
        .child(chips)
        .child(div().flex_1())
        .child(input)
        .child(buttons);
        div()
            .id("theme-sample")
            .relative()
            .w_full()
            .h(rems(11.))
            .flex()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(sidebar)
            .child(main)
            .child(popover)
            .into_any_element()
    }
}

impl Render for ThemeEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let inspecting = self.inspecting;
        let body = match self.mode {
            Mode::Simple => self.simple(cx),
            Mode::Advanced => self.advanced(window, cx),
        };
        v_flex()
            .id("theme-editor")
            .track_focus(&self.focus)
            // Before the sheet's own Escape, which would close it unasked.
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.request_close(window, cx)))
            .on_action(cx.listener(|this, _: &crate::actions::ToggleThemeEditor, window, cx| this.request_close(window, cx)))
            .size_full()
            .gap_4()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).child("Name"))
                    .child(Input::new(&self.name).small())
                    .when_some(self.error.clone(), |el, e| el.child(div().text_xs().text_color(theme.danger).child(e))),
            )
            .child(h_flex().gap_2().flex_wrap().children(self.variant_tabs(cx)).child(div().flex_1()).child(self.mode_tabs(cx)))
            .child(
                v_flex()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().text_xs().font_weight(FontWeight::MEDIUM).child("Sample"))
                            .child(
                                Button::new("theme-editor-inspect")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(Lucide::Crosshair))
                                    .label("Inspect")
                                    .selected(inspecting)
                                    .tooltip("Click a part of the sample to see the colors it uses")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspecting = !this.inspecting;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(self.sample(cx))
                    .when(inspecting, |el| {
                        el.child(div().text_xs().text_color(theme.muted_foreground).child("Click a part to list its colors under Advanced."))
                    }),
            )
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::SharedString;
    use gpui_kit::component::{ThemeConfig, ThemeMode};

    use super::{discard_title, follow};

    #[test]
    fn the_discard_question_names_the_theme() {
        assert_eq!(discard_title("Ember"), "Discard changes to “Ember”?");
        assert_eq!(discard_title(""), "Discard changes to this theme?", "a name cleared in the field");
    }

    fn theme(name: &str, dark: bool) -> ThemeConfig {
        let mut t = ThemeConfig::default();
        t.name = name.to_owned().into();
        t.mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
        t
    }

    #[test]
    fn a_saved_family_keeps_each_mode_on_its_own_theme() {
        let original: Vec<SharedString> = ["Brew Latte", "Brew Frappe", "Brew Mocha"].map(Into::into).to_vec();
        let saved = [theme("Cafe Latte", false), theme("Cafe Frappe", true), theme("Cafe Mocha", true)];
        // The second dark variant stays in use under its new name, not the first.
        assert_eq!(follow(&original, &saved, "Brew Mocha", true).as_deref(), Some("Cafe Mocha"));
        assert_eq!(follow(&original, &saved, "Brew Latte", false).as_deref(), Some("Cafe Latte"));
        // A theme of another file is left alone.
        assert_eq!(follow(&original, &saved, "Ayu Dark", true), None);
        // A variant that turned light hands the dark half to the file’s first dark theme.
        let turned = [theme("Cafe Latte", false), theme("Cafe Frappe", false), theme("Cafe Mocha", true)];
        assert_eq!(follow(&original, &turned, "Brew Frappe", true).as_deref(), Some("Cafe Mocha"));
    }
}
