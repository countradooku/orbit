//! Themes grouped into families, the way the theme cards and the palette
//! show them: one card per family, one orb per variant.
//!
//! A bundled or plugin theme's family is its name without a trailing
//! "Light" or "Dark" (`Ayu Light` and `Ayu Dark` are Ayu); a theme with
//! no such word is a family of its own (`Tokyo Night`). A custom theme file
//! is one family whatever its themes are called. Orbit's own family comes
//! first, then this computer's own themes, then the rest by name.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::ThemeConfig;
use gpui_kit::{App, SharedString};

use crate::theme;

/// Where a family comes from: what can be done with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Orbit,
    Bundled,
    Plugin,
    /// One of this computer's theme files: it can be edited, exported and
    /// removed.
    Custom(PathBuf),
}

/// One theme of a family.
#[derive(Clone, Debug)]
pub struct Variant {
    pub theme: Rc<ThemeConfig>,
    /// The variant's name within its family ("Light", "Mocha").
    pub label: SharedString,
}

impl Variant {
    pub fn name(&self) -> &SharedString {
        &self.theme.name
    }

    pub fn dark(&self) -> bool {
        self.theme.mode.is_dark()
    }
}

#[derive(Clone, Debug)]
pub struct Family {
    pub name: SharedString,
    pub source: Source,
    /// Light variants first, then dark ones.
    pub variants: Vec<Variant>,
}

impl Family {
    /// The variant a click on the card uses for light mode.
    pub fn light(&self) -> Option<&Variant> {
        self.variants.iter().find(|v| !v.dark())
    }

    /// The variant a click on the card uses for dark mode.
    pub fn dark(&self) -> Option<&Variant> {
        self.variants.iter().find(|v| v.dark())
    }

    /// `Some(dark)` when every variant is for the same mode.
    pub fn single_mode(&self) -> Option<bool> {
        match (self.light(), self.dark()) {
            (Some(_), None) => Some(false),
            (None, Some(_)) => Some(true),
            _ => None,
        }
    }

    pub fn is_custom(&self) -> bool {
        matches!(self.source, Source::Custom(_))
    }

    /// Whether `name` is one of its variants.
    pub fn holds(&self, name: &str) -> bool {
        self.variants.iter().any(|v| v.name().as_ref() == name)
    }
}

/// A theme's family name: its name without a trailing "Light" or "Dark".
pub fn family_name(theme: &str) -> &str {
    for suffix in [" Light", " Dark", " light", " dark"] {
        if let Some(rest) = theme.strip_suffix(suffix)
            && !rest.trim().is_empty()
        {
            return rest.trim_end();
        }
    }
    theme
}

/// A variant's name within `family`: what follows the family's name, or
/// the mode when nothing does.
fn variant_label(family: &str, theme: &ThemeConfig) -> SharedString {
    let rest = theme.name.strip_prefix(family).map(str::trim).unwrap_or(theme.name.as_ref());
    if rest.is_empty() {
        if theme.mode.is_dark() { "Dark".into() } else { "Light".into() }
    } else {
        rest.to_owned().into()
    }
}

fn family_of(name: SharedString, source: Source, mut themes: Vec<Rc<ThemeConfig>>) -> Family {
    themes.sort_by(|a, b| a.mode.is_dark().cmp(&b.mode.is_dark()).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    let variants = themes.into_iter().map(|theme| Variant { label: variant_label(&name, &theme), theme }).collect();
    Family { name, source, variants }
}

/// Groups bundled and plugin themes by [`family_name`]: Orbit's family
/// first, then by name.
pub fn group(themes: impl IntoIterator<Item = (Rc<ThemeConfig>, Source)>) -> Vec<Family> {
    let mut by_name: Vec<(SharedString, Source, Vec<Rc<ThemeConfig>>)> = Vec::new();
    for (theme, source) in themes {
        let name: SharedString = family_name(&theme.name).to_owned().into();
        match by_name.iter_mut().find(|(n, s, _)| *n == name && *s == source) {
            Some((_, _, list)) => list.push(theme),
            None => by_name.push((name, source, vec![theme])),
        }
    }
    let mut families: Vec<Family> = by_name.into_iter().map(|(name, source, themes)| family_of(name, source, themes)).collect();
    families.sort_by(|a, b| (a.source != Source::Orbit).cmp(&(b.source != Source::Orbit)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    families
}

/// Every family on offer: Orbit's, this computer's own themes (one family
/// per file), then the bundled and plugin ones.
pub fn families(cx: &App) -> Vec<Family> {
    let custom = theme::custom(cx);
    let others = gpui_kit::component::ThemeRegistry::global(cx)
        .themes()
        .values()
        .filter(|t| !t.name.starts_with("Default "))
        .cloned()
        .map(|t| {
            let source = if t.name.as_ref() == theme::ORBIT_LIGHT || t.name.as_ref() == theme::ORBIT_DARK { Source::Orbit } else { Source::Bundled };
            (t, source)
        })
        .chain(crate::plugins::themes(cx).into_iter().map(|t| (t, Source::Plugin)));
    let mut out = group(others);
    // This computer's own come right after Orbit's: they are what was
    // made or imported here, so they are kept in view.
    let at = out.iter().take_while(|f| f.source == Source::Orbit).count();
    out.splice(at..at, custom.iter().map(|file| family_of(file.name.clone(), Source::Custom(file.path.clone()), file.themes.clone())));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::ThemeMode;

    fn theme(name: &str, dark: bool) -> Rc<ThemeConfig> {
        let mut t = ThemeConfig::default();
        t.name = name.to_owned().into();
        t.mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
        Rc::new(t)
    }

    #[test]
    fn family_names_drop_a_trailing_mode() {
        assert_eq!(family_name("Ayu Light"), "Ayu");
        assert_eq!(family_name("macOS Classic Dark"), "macOS Classic");
        assert_eq!(family_name("Tokyo Night"), "Tokyo Night");
        assert_eq!(family_name("Dark"), "Dark", "a name that is only the mode stays");
    }

    #[test]
    fn light_and_dark_pair_up_and_orbit_comes_first() {
        let families = group([
            (theme("Ayu Dark", true), Source::Bundled),
            (theme("Tokyo Night", true), Source::Bundled),
            (theme("Orbit Dark", true), Source::Orbit),
            (theme("Ayu Light", false), Source::Bundled),
            (theme("Orbit Light", false), Source::Orbit),
            (theme("Aurora Light", false), Source::Bundled),
        ]);
        let names: Vec<&str> = families.iter().map(|f| f.name.as_ref()).collect();
        assert_eq!(names, ["Orbit", "Aurora", "Ayu", "Tokyo Night"]);
        let ayu = &families[2];
        assert_eq!(ayu.light().unwrap().name(), "Ayu Light");
        assert_eq!(ayu.dark().unwrap().name(), "Ayu Dark");
        assert_eq!(ayu.variants.iter().map(|v| v.label.as_ref()).collect::<Vec<_>>(), ["Light", "Dark"], "light first");
        assert_eq!(ayu.single_mode(), None);
        assert_eq!(families[1].single_mode(), Some(false));
        assert_eq!(families[3].single_mode(), Some(true));
        assert_eq!(families[3].variants[0].label, "Dark", "a variant named like its family reads as its mode");
    }

    #[test]
    fn a_plugin_theme_never_joins_a_bundled_family() {
        let families = group([(theme("Ayu Light", false), Source::Bundled), (theme("Ayu Dark", true), Source::Plugin)]);
        assert_eq!(families.len(), 2);
        assert!(families.iter().all(|f| f.single_mode().is_some()));
    }

    #[test]
    fn a_custom_file_is_one_family_with_labels_after_its_name() {
        let family =
            family_of("Ember".into(), Source::Custom("ember.json".into()), vec![theme("Ember Coal", true), theme("Ember Ash", false)]);
        assert_eq!(family.variants.iter().map(|v| v.label.as_ref()).collect::<Vec<_>>(), ["Ash", "Coal"]);
        assert!(family.is_custom());
        assert!(family.holds("Ember Coal"));
    }
}
