//! Themes grouped into families, the way the theme cards and the palette
//! show them: one card per family, one orb per variant.
//!
//! A family is a theme file: each bundled file is one (Catppuccin's
//! Latte, Frappe, Macchiato and Mocha; Tokyo Night's Night, Storm and
//! Moon), each of this computer's own files is one, and a plugin's themes
//! are one under the plugin's name. Light variants come first, then dark
//! ones, each in the order the file lists them. Orbit's own family comes
//! first, then this computer's, then the rest by name.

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
    /// Unique among families (two sources may use the same name): what
    /// cards and palette rows are keyed by.
    pub key: SharedString,
    pub name: SharedString,
    pub source: Source,
    /// Light variants first, then dark ones, each in file order.
    pub variants: Vec<Variant>,
}

impl Family {
    /// The first light variant.
    pub fn light(&self) -> Option<&Variant> {
        self.variants.iter().find(|v| !v.dark())
    }

    /// The first dark variant.
    pub fn dark(&self) -> Option<&Variant> {
        self.variants.iter().find(|v| v.dark())
    }

    /// The variants a click on the card uses, per mode: the one in use for
    /// that mode when it is one of this family's, else the first.
    pub fn pick(&self, light_in_use: &str, dark_in_use: &str) -> (Option<&Variant>, Option<&Variant>) {
        let of = |dark: bool, in_use: &str| {
            self.variants.iter().find(|v| v.dark() == dark && v.name().as_ref() == in_use).or_else(|| self.variants.iter().find(|v| v.dark() == dark))
        };
        (of(false, light_in_use), of(true, dark_in_use))
    }

    /// `Some(dark)` when every variant is for the same mode.
    pub fn single_mode(&self) -> Option<bool> {
        match (self.light(), self.dark()) {
            (Some(_), None) => Some(false),
            (None, Some(_)) => Some(true),
            _ => None,
        }
    }

    /// What the family offers, in words: "Light and dark", "Dark only",
    /// "1 light, 3 dark".
    pub fn modes_text(&self) -> String {
        let darks = self.variants.iter().filter(|v| v.dark()).count();
        let lights = self.variants.len() - darks;
        match (lights, darks) {
            (1, 1) => "Light and dark".into(),
            (1, 0) => "Light only".into(),
            (0, 1) => "Dark only".into(),
            (n, 0) => format!("{n} light"),
            (0, n) => format!("{n} dark"),
            (l, d) => format!("{l} light, {d} dark"),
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

/// A theme file's worth of themes, before they become a [`Family`].
pub struct File {
    pub name: SharedString,
    pub source: Source,
    /// In the order the file lists them.
    pub themes: Vec<Rc<ThemeConfig>>,
}

/// The variants' names within their family: what follows the words all of
/// them share ("Catppuccin Mocha" is "Mocha"), else what follows the
/// family's name, else the mode.
fn labels(family: &str, themes: &[Rc<ThemeConfig>]) -> Vec<SharedString> {
    let words: Vec<Vec<&str>> = themes.iter().map(|t| t.name.split_whitespace().collect()).collect();
    let shortest = words.iter().map(Vec::len).min().unwrap_or(0);
    let shared = if themes.len() > 1 {
        (0..shortest.saturating_sub(1)).take_while(|&ix| words.iter().all(|w| w[ix] == words[0][ix])).count()
    } else {
        0
    };
    themes
        .iter()
        .zip(&words)
        .map(|(theme, words)| {
            if shared > 0 {
                return words[shared..].join(" ").into();
            }
            let rest = theme.name.strip_prefix(family).filter(|r| r.is_empty() || r.starts_with(' ')).map(str::trim).unwrap_or(theme.name.as_ref());
            match rest {
                "" if theme.mode.is_dark() => "Dark".into(),
                "" => "Light".into(),
                rest => rest.to_owned().into(),
            }
        })
        .collect()
}

fn family_of(file: File) -> Family {
    let key: SharedString = match &file.source {
        Source::Orbit | Source::Bundled => format!("bundled:{}", file.name),
        Source::Plugin => format!("plugin:{}", file.name),
        Source::Custom(path) => format!("custom:{}", path.display()),
    }
    .into();
    let labels = labels(&file.name, &file.themes);
    let mut variants: Vec<Variant> = file.themes.into_iter().zip(labels).map(|(theme, label)| Variant { theme, label }).collect();
    // Light first; a stable sort keeps the file's order within a mode.
    variants.sort_by_key(Variant::dark);
    Family { key, name: file.name, source: file.source, variants }
}

/// Families from theme files: Orbit's first, then this computer's own in
/// the order given, then the rest by name.
pub fn group(files: impl IntoIterator<Item = File>) -> Vec<Family> {
    let mut families: Vec<Family> = files.into_iter().filter(|f| !f.themes.is_empty()).map(family_of).collect();
    let rank = |f: &Family| match f.source {
        Source::Orbit => 0,
        Source::Custom(_) => 1,
        _ => 2,
    };
    families.sort_by(|a, b| {
        rank(a).cmp(&rank(b)).then_with(|| if rank(a) == 2 { a.name.to_lowercase().cmp(&b.name.to_lowercase()) } else { std::cmp::Ordering::Equal })
    });
    families
}

/// Every family on offer: Orbit's, this computer's own themes (one family
/// per file), then the bundled and plugin ones.
pub fn families(cx: &App) -> Vec<Family> {
    let registry = gpui_kit::component::ThemeRegistry::global(cx);
    let bundled = theme::bundled_files(cx);
    let bundled = bundled.iter().map(|file| File {
        name: file.family.clone(),
        source: if file.family.as_ref() == theme::ORBIT_FAMILY { Source::Orbit } else { Source::Bundled },
        themes: file.names.iter().filter_map(|n| registry.themes().get(n).cloned()).collect(),
    });
    let custom = theme::custom(cx);
    let custom = custom.iter().map(|file| File { name: file.name.clone(), source: Source::Custom(file.path.clone()), themes: file.themes.clone() });
    let plugins = crate::plugins::theme_families(cx).into_iter().map(|(name, themes)| File { name, source: Source::Plugin, themes });
    group(bundled.chain(custom).chain(plugins).collect::<Vec<_>>())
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

    fn file(name: &str, source: Source, themes: &[(&str, bool)]) -> File {
        File { name: name.into(), source, themes: themes.iter().map(|(n, d)| theme(n, *d)).collect() }
    }

    fn names(family: &Family) -> Vec<&str> {
        family.variants.iter().map(|v| v.name().as_ref()).collect()
    }

    fn labels_of(family: &Family) -> Vec<&str> {
        family.variants.iter().map(|v| v.label.as_ref()).collect()
    }

    #[test]
    fn a_file_is_one_family_light_first_in_file_order() {
        let families = group([
            file("Tokyo Night", Source::Bundled, &[("Tokyo Night", true), ("Tokyo Storm", true), ("Tokyo Moon", true)]),
            file(
                "Catppuccin",
                Source::Bundled,
                &[("Catppuccin Frappe", true), ("Catppuccin Latte", false), ("Catppuccin Macchiato", true), ("Catppuccin Mocha", true)],
            ),
            file("Orbit", Source::Orbit, &[("Orbit Light", false), ("Orbit Dark", true)]),
        ]);
        let family_names: Vec<&str> = families.iter().map(|f| f.name.as_ref()).collect();
        assert_eq!(family_names, ["Orbit", "Catppuccin", "Tokyo Night"]);
        let catppuccin = &families[1];
        assert_eq!(names(catppuccin), ["Catppuccin Latte", "Catppuccin Frappe", "Catppuccin Macchiato", "Catppuccin Mocha"]);
        assert_eq!(labels_of(catppuccin), ["Latte", "Frappe", "Macchiato", "Mocha"]);
        assert_eq!(catppuccin.single_mode(), None);
        assert_eq!(catppuccin.modes_text(), "1 light, 3 dark");
        let tokyo = &families[2];
        assert_eq!(labels_of(tokyo), ["Night", "Storm", "Moon"], "the file's order, not the alphabet's");
        assert_eq!(tokyo.single_mode(), Some(true));
        assert_eq!(tokyo.modes_text(), "3 dark");
        assert_eq!(labels_of(&families[0]), ["Light", "Dark"]);
        assert_eq!(families[0].modes_text(), "Light and dark");
    }

    #[test]
    fn a_card_keeps_the_variants_in_use_and_falls_back_to_the_first() {
        let families = group([file(
            "Catppuccin",
            Source::Bundled,
            &[("Catppuccin Latte", false), ("Catppuccin Frappe", true), ("Catppuccin Mocha", true)],
        )]);
        let catppuccin = &families[0];
        let (light, dark) = catppuccin.pick("Orbit Light", "Catppuccin Mocha");
        assert_eq!(light.unwrap().name(), "Catppuccin Latte");
        assert_eq!(dark.unwrap().name(), "Catppuccin Mocha", "the dark variant in use stays");
        let (_, dark) = catppuccin.pick("Orbit Light", "Ayu Dark");
        assert_eq!(dark.unwrap().name(), "Catppuccin Frappe", "else the first dark one");
    }

    #[test]
    fn labels_fall_back_to_the_family_name_then_the_mode() {
        let families = group([
            file("Adventure", Source::Bundled, &[("Adventure", true), ("Adventure Time", true)]),
            file("Alduin", Source::Bundled, &[("Alduin", true)]),
            file("Aurora", Source::Bundled, &[("Aurora Light", false)]),
        ]);
        assert_eq!(labels_of(&families[0]), ["Dark", "Time"]);
        assert_eq!(labels_of(&families[1]), ["Dark"]);
        assert_eq!(labels_of(&families[2]), ["Light"]);
        assert_eq!(families[2].modes_text(), "Light only");
    }

    #[test]
    fn this_computers_files_follow_orbit_and_plugins_are_their_own_family() {
        let families = group([
            file("Ayu", Source::Bundled, &[("Ayu Light", false), ("Ayu Dark", true)]),
            file("Midnight pack", Source::Plugin, &[("Ayu Midnight", true)]),
            file("Ember", Source::Custom("ember.json".into()), &[("Ember Coal", true), ("Ember Ash", false)]),
            file("Orbit", Source::Orbit, &[("Orbit Light", false), ("Orbit Dark", true)]),
            file("Empty", Source::Bundled, &[]),
        ]);
        let family_names: Vec<&str> = families.iter().map(|f| f.name.as_ref()).collect();
        assert_eq!(family_names, ["Orbit", "Ember", "Ayu", "Midnight pack"], "an empty file has no card");
        let ember = &families[1];
        assert_eq!(labels_of(ember), ["Ash", "Coal"]);
        assert!(ember.is_custom());
        assert!(ember.holds("Ember Coal"));
        assert_eq!(families[3].source, Source::Plugin);
        assert_ne!(families[2].key, families[3].key);
        // Two families of the same name from different sources stay apart.
        let twins = group([file("Ayu", Source::Bundled, &[("Ayu Light", false)]), file("Ayu", Source::Plugin, &[("Ayu Neon", true)])]);
        assert_eq!(twins.len(), 2);
        assert_ne!(twins[0].key, twins[1].key);
    }

    #[gpui_kit::test]
    fn the_bundled_files_load_as_one_family_each(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            let families = families(cx);
            let find = |name: &str| families.iter().find(|f| f.name.as_ref() == name).unwrap_or_else(|| panic!("{name} has a card"));
            assert_eq!(families[0].name, "Orbit");
            assert_eq!(labels_of(find("Catppuccin")), ["Latte", "Frappe", "Macchiato", "Mocha"]);
            assert_eq!(labels_of(find("Tokyo Night")), ["Night", "Storm", "Moon"]);
            assert_eq!(names(find("Ayu")), ["Ayu Light", "Ayu Dark"]);
            assert!(families.iter().all(|f| !f.name.starts_with("Default")), "GPUI Kit's own two are not offered");
            // Every bundled theme is on exactly one card.
            let on_cards: usize = families.iter().map(|f| f.variants.len()).sum();
            assert_eq!(on_cards, crate::theme::all(cx).len());
        });
    }
}
