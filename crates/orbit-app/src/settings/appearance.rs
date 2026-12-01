//! Settings › Appearance: the theme, text (font families and sizes, with
//! live samples) and motion.
//!
//! The theme section is [`theme_section`] alone, so the theme switcher can
//! replace it without touching the rest of the page.

use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::*;
use orbit_proto::*;

use super::controls::{self, font_picker};
use super::kit::{FieldPlace, RenderOptions, Setter, SettingField, SettingGroup, SettingItem, SettingPage, SliderOptions};
use super::pages::choice;
use super::{get, nav, update};
use crate::theme;

pub(super) fn page(cx: &App) -> SettingPage {
    SettingPage::new(nav::APPEARANCE).groups([
        theme_section(cx),
        text_section(),
        SettingGroup::new().title("Motion").item(
            SettingItem::new(
                "Reduce motion",
                choice(
                    vec![(Motion::System, "Match system".into()), (Motion::Reduce, "Reduce".into()), (Motion::Allow, "Allow".into())],
                    |s| s.appearance.motion,
                    |s, v| s.appearance.motion = v,
                    Motion::System,
                ),
            )
            .description("With motion reduced, panels and dialogs appear without animating and nothing pulses or spins.")
            .keywords(["animation", "accessibility"]),
        ),
    ])
}

// ── Theme ────────────────────────────────────────────────────────────────

/// The color mode and the light and dark themes.
pub(super) fn theme_section(cx: &App) -> SettingGroup {
    SettingGroup::new().title("Theme").items([
        SettingItem::new(
            "Appearance",
            choice(
                vec![(ColorMode::System, "Match system".into()), (ColorMode::Light, "Light".into()), (ColorMode::Dark, "Dark".into())],
                |s| s.appearance.mode,
                |s, v| s.appearance.mode = v,
                ColorMode::System,
            ),
        )
        .keywords(["dark mode", "light mode", "color", "theme"]),
        SettingItem::new("Light theme", theme_field(false, cx)).description("Used while the appearance is light.").keywords(["color"]),
        SettingItem::new("Dark theme", theme_field(true, cx)).description("Used while the appearance is dark.").keywords(["color"]),
    ])
}

fn theme_field(dark: bool, cx: &App) -> SettingField<SharedString> {
    let items = theme::names(dark, cx).into_iter().map(|name| (name.clone(), name)).collect();
    let orbit = if dark { theme::ORBIT_DARK } else { theme::ORBIT_LIGHT };
    SettingField::scrollable_dropdown(
        items,
        move |cx| {
            let a = &get(cx).appearance;
            theme::resolve(if dark { &a.dark_theme } else { &a.light_theme }, dark, cx)
        },
        move |picked: SharedString, cx| {
            let name = if picked.as_ref() == orbit { String::new() } else { picked.to_string() };
            update(cx, |s| if dark { s.appearance.dark_theme = name } else { s.appearance.light_theme = name });
        },
    )
    .default_value(orbit)
}

// ── Text ─────────────────────────────────────────────────────────────────

/// What a font row sets.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Interface,
    Code,
    Terminal,
}

impl Role {
    fn key(self) -> &'static str {
        match self {
            Role::Interface => "interface",
            Role::Code => "code",
            Role::Terminal => "terminal",
        }
    }

    fn family(self, cx: &App) -> &str {
        let fonts = &crate::prefs::get(cx).fonts;
        match self {
            Role::Interface => &fonts.interface,
            Role::Code => &fonts.code,
            Role::Terminal => &fonts.terminal,
        }
    }

    fn set_family(self, family: String, cx: &mut App) {
        crate::prefs::update(cx, |p| match self {
            Role::Interface => p.fonts.interface = family,
            Role::Code => p.fonts.code = family,
            Role::Terminal => p.fonts.terminal = family,
        });
        super::reapply_theme(cx);
    }

    /// The size the slider shows, in its own unit.
    fn size(self, cx: &App) -> f64 {
        let a = &get(cx).appearance;
        f64::from(match self {
            Role::Interface => a.ui_scale,
            Role::Code => a.code_font_size,
            Role::Terminal => a.terminal_font(),
        })
    }

    fn set_size(self, v: f64, cx: &mut App) {
        update(cx, |s| match self {
            Role::Interface => s.appearance.ui_scale = (v.round() as u16).clamp(UI_SCALE_MIN, UI_SCALE_MAX),
            Role::Code => s.appearance.code_font_size = (v.round() as u16).clamp(CODE_FONT_MIN, CODE_FONT_MAX),
            Role::Terminal => s.appearance.terminal_font_size = (v.round() as u16).clamp(CODE_FONT_MIN, CODE_FONT_MAX),
        });
    }

    fn slider(self) -> SliderOptions {
        match self {
            Role::Interface => SliderOptions::new(f64::from(UI_SCALE_MIN), f64::from(UI_SCALE_MAX), 5.)
                .badge(|v| format!("{v:.0} %").into())
                .on_release(),
            Role::Code | Role::Terminal => {
                SliderOptions::new(f64::from(CODE_FONT_MIN), f64::from(CODE_FONT_MAX), 1.).badge(|v| format!("{v:.0} px").into())
            }
        }
    }

    /// The family and the size differ from their defaults.
    fn is_dirty(self, cx: &App) -> bool {
        let (a, defaults) = (&get(cx).appearance, AppearanceSettings::default());
        let size = match self {
            Role::Interface => a.ui_scale != defaults.ui_scale,
            Role::Code => a.code_font_size != defaults.code_font_size,
            Role::Terminal => a.terminal_font_size != defaults.terminal_font_size,
        };
        size || !self.family(cx).is_empty()
    }

    fn reset(self, cx: &mut App) {
        let defaults = AppearanceSettings::default();
        update(cx, |s| match self {
            Role::Interface => s.appearance.ui_scale = defaults.ui_scale,
            Role::Code => s.appearance.code_font_size = defaults.code_font_size,
            Role::Terminal => s.appearance.terminal_font_size = defaults.terminal_font_size,
        });
        self.set_family(String::new(), cx);
    }
}

/// A family picker beside a size slider.
fn font_field(role: Role, title: &'static str) -> SettingField<SharedString> {
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let family = SharedString::from(role.family(cx).to_owned());
        let set: Setter<String> = Rc::new(move |family, cx| role.set_family(family, cx));
        let picker = font_picker(role.key(), title, family, set, options.is_disabled(), window, cx);
        let place = FieldPlace {
            key: SharedString::from(format!("font-size:{}", role.key())),
            title: SharedString::from(format!("{title} size")),
            options: *options,
        };
        let size = role.size(cx);
        let slider = controls::slider(&role.slider(), size, Rc::new(move |v, cx| role.set_size(v, cx)), &place, window, cx);
        h_flex().gap_4().child(picker).child(slider)
    })
    .on_reset(move |cx| role.is_dirty(cx), move |_, cx| role.reset(cx))
}

fn text_section() -> SettingGroup {
    let m = super::mod_key();
    SettingGroup::new().title("Text").items([
        SettingItem::new("Interface", font_field(Role::Interface, "Interface font"))
            .description(format!(
                "The font of menus, lists and messages, and the size of everything: text, spacing and controls zoom together. {m}+= and {m}+- zoom too; {m}+0 resets."
            ))
            .keywords(["font", "family", "zoom", "font size", "scale", "interface size", "typeface"]),
        SettingItem::new("Code", font_field(Role::Code, "Code font"))
            .description("Code, diffs and command output, in pixels before zoom.")
            .keywords(["font", "family", "monospace", "code font size", "typeface"])
            .footer(|_, cx| controls::code_sample(cx)),
        SettingItem::new("Terminal", font_field(Role::Terminal, "Terminal font"))
            .description("Follows the code font and its size until you choose otherwise. Fonts are kept on this computer.")
            .keywords(["font", "family", "monospace", "terminal font size", "shell"])
            .footer(|_, cx| controls::terminal_sample(cx)),
    ])
}

#[cfg(test)]
mod tests {
    use super::Role;

    #[test]
    fn sliders_cover_the_settings_ranges() {
        let interface = Role::Interface.slider();
        assert_eq!((interface.min, interface.max), (f64::from(orbit_proto::UI_SCALE_MIN), f64::from(orbit_proto::UI_SCALE_MAX)));
        assert_eq!((interface.badge)(100.), "100 %");
        let code = Role::Code.slider();
        assert_eq!((code.min, code.max, code.step), (10., 20., 1.));
        assert_eq!((code.badge)(13.), "13 px");
    }
}
