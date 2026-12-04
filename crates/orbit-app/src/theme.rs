//! Orbit's theme: GPUI Kit's component system with Orbit's color roles.
//!
//! Colors live only in theme files (the theme layer): Orbit's own pair in
//! `assets/orbit-theme.json`, plus the GPUI Kit theme collection in
//! `assets/themes/` (copied from the GPUI Kit repository, Apache-2.0), each
//! file one family of themes ([`bundled_files`]). Views read semantic tokens
//! from `cx.theme()`.
//!
//! [`apply`] is the one place appearance settings reach the theme: the light
//! and dark theme choice, the color mode, interface zoom (the base font, so
//! everything on the rem scale follows), the code and terminal font sizes,
//! and this computer's font families (`crate::prefs::FontPrefs`).
//!
//! It also owns the two tokens floating surfaces share, [`radius_float`] and
//! [`elevation`]: the composer, Orbit's own popovers and its dialogs. The
//! rest of the window stays flat.
//!
//! **Live preview.** [`preview`] shows a theme without saving it: every
//! later [`apply`] lays it over the stored settings until [`end_preview`]
//! puts the stored ones back. The theme cards, the palette's Change theme
//! and the theme editor preview through it; the window re-themes in one
//! frame, as a saved change does.
//!
//! **Custom themes** are this computer's own GPUI Kit theme files in
//! `<data folder>/themes/` (one family per file), read at start and again
//! when the window comes to the front after they changed ([`reload_custom_if_changed`]),
//! like `keybindings.json`. A stored theme name that only exists on another
//! computer falls back to Orbit's ([`resolve`]), unless the host publishes
//! it (`crate::host_themes`), which fetches it.
//!
//! **Background images.** A theme file may have an image beside it with
//! the same name (`harbor.json` and `harbor.png`; WebP, PNG or JPEG), as a
//! host publishes them. The theme in use shows it faintly behind the
//! window ([`background_layer`]).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode, ThemeRegistry, ThemeSet};
use gpui_kit::*;
use orbit_proto::{AppearanceSettings, ColorMode};

const ORBIT_THEMES: &str = include_str!("../assets/orbit-theme.json");
/// The bundled theme files, each one family, by the name its card shows.
const BUNDLED_THEMES: &[(&str, &str)] = &[
    ("Adventure", include_str!("../assets/themes/adventure.json")),
    ("Alduin", include_str!("../assets/themes/alduin.json")),
    ("Asciinema", include_str!("../assets/themes/asciinema.json")),
    ("Aurora", include_str!("../assets/themes/aurora.json")),
    ("Ayu", include_str!("../assets/themes/ayu.json")),
    ("Catppuccin", include_str!("../assets/themes/catppuccin.json")),
    ("Everforest", include_str!("../assets/themes/everforest.json")),
    ("Fahrenheit", include_str!("../assets/themes/fahrenheit.json")),
    ("Flexoki", include_str!("../assets/themes/flexoki.json")),
    ("Gruvbox", include_str!("../assets/themes/gruvbox.json")),
    ("Harper", include_str!("../assets/themes/harper.json")),
    ("Hybrid", include_str!("../assets/themes/hybrid.json")),
    ("Jellybeans", include_str!("../assets/themes/jellybeans.json")),
    ("Kibble", include_str!("../assets/themes/kibble.json")),
    ("macOS Classic", include_str!("../assets/themes/macos-classic.json")),
    ("Mellifluous", include_str!("../assets/themes/mellifluous.json")),
    ("Molokai", include_str!("../assets/themes/molokai.json")),
    ("Solarized", include_str!("../assets/themes/solarized.json")),
    ("Spaceduck", include_str!("../assets/themes/spaceduck.json")),
    ("Tokyo Night", include_str!("../assets/themes/tokyonight.json")),
    ("Twilight", include_str!("../assets/themes/twilight.json")),
];

pub const ORBIT_LIGHT: &str = "Orbit Light";
pub const ORBIT_DARK: &str = "Orbit Dark";

/// The base font at 100 % zoom; the whole interface is derived from it.
/// At 15 the rem's `text_sm` is about 13.1px (row text) and `text_xs`
/// 11.25px (metadata), close to T3 Code's reading sizes; 14 was denser but
/// left body text smaller than T3's metadata. Debug builds take
/// `ORBIT_DEBUG_BASE_FONT` instead, to compare sizes in screenshots.
const BASE_FONT: f32 = 15.;
const RADIUS: f32 = 8.;
const RADIUS_LG: f32 = 12.;

/// The families the theme uses when neither the user nor the theme file
/// names one: GPUI Kit's defaults, captured before Orbit changes them.
struct DefaultFonts {
    ui: SharedString,
    mono: SharedString,
}

impl Global for DefaultFonts {}

pub fn install(cx: &mut App) {
    let defaults = DefaultFonts { ui: cx.theme().font_family.clone(), mono: cx.theme().mono_font_family.clone() };
    cx.set_global(defaults);
    let registry = ThemeRegistry::global_mut(cx);
    let mut files = Vec::with_capacity(BUNDLED_THEMES.len() + 1);
    for (family, json) in std::iter::once((ORBIT_FAMILY, ORBIT_THEMES)).chain(BUNDLED_THEMES.iter().copied()) {
        // The registry parses the file; the themes it gained are this
        // file's, in the order the file names them (no second parse).
        let before: std::collections::HashSet<SharedString> = registry.themes().keys().cloned().collect();
        if let Err(err) = registry.load_themes_from_str(json) {
            log::error!("The bundled theme file {family} failed to load: {err}");
            continue;
        }
        let mut names: Vec<SharedString> = registry.themes().keys().filter(|n| !before.contains(*n)).cloned().collect();
        names.sort_by_key(|n| json.find(&format!("\"{n}\"")).unwrap_or(usize::MAX));
        files.push(BundledFile { family: family.into(), names });
    }
    cx.set_global(BundledFiles(Rc::new(files)));
    apply(&AppearanceSettings::default(), None, cx);
}

/// The family name of Orbit's own theme file.
pub const ORBIT_FAMILY: &str = "Orbit";

/// One bundled theme file: its family's name and its themes, in file order.
#[derive(Clone, Debug)]
pub struct BundledFile {
    pub family: SharedString,
    pub names: Vec<SharedString>,
}

#[derive(Default)]
struct BundledFiles(Rc<Vec<BundledFile>>);

impl Global for BundledFiles {}

/// The bundled theme files, Orbit's first, as [`install`] loaded them.
pub fn bundled_files(cx: &App) -> Rc<Vec<BundledFile>> {
    cx.try_global::<BundledFiles>().map(|f| f.0.clone()).unwrap_or_default()
}

/// Names of the installed themes for light or dark mode: Orbit's first,
/// then the rest by name.
pub fn names(dark: bool, cx: &App) -> Vec<SharedString> {
    let orbit = if dark { ORBIT_DARK } else { ORBIT_LIGHT };
    let mut names: Vec<SharedString> = all(cx)
        .into_iter()
        .filter(|t| t.mode.is_dark() == dark && t.name.as_ref() != orbit)
        .map(|t| t.name.clone())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names.insert(0, orbit.into());
    names
}

/// Every theme on offer, light and dark: the bundled ones (without GPUI
/// Kit's two defaults), plugins' and this computer's own.
pub fn all(cx: &App) -> Vec<Rc<ThemeConfig>> {
    let mut out: Vec<Rc<ThemeConfig>> =
        ThemeRegistry::global(cx).themes().values().filter(|t| !t.name.starts_with("Default ")).cloned().collect();
    out.extend(crate::plugins::themes(cx));
    out.extend(custom(cx).iter().flat_map(|file| file.themes.iter().cloned()));
    out.extend(crate::host_themes::files(cx).iter().flat_map(|file| file.themes.iter().cloned()));
    out
}

/// Whether a theme called `name` comes from this computer: bundled, a
/// plugin's or its own file. The host's published themes don't take such
/// a name.
pub fn taken_locally(name: &str, cx: &App) -> bool {
    ThemeRegistry::global(cx).themes().contains_key(name)
        || crate::plugins::theme(name, cx).is_some()
        || custom(cx).iter().flat_map(|f| f.themes.iter()).any(|t| t.name.as_ref() == name)
}

/// The background image of the theme called `name`: beside its file here,
/// or published with it by the host.
pub fn background_of(name: &str, cx: &App) -> Option<PathBuf> {
    cx.try_global::<CustomThemes>()
        .and_then(|c| c.backgrounds.get(name).cloned())
        .or_else(|| crate::host_themes::background(name, cx))
}

/// How strongly a theme's background image shows through.
const BACKGROUND_OPACITY: f32 = 0.12;

/// The theme in use's background image, faint over the whole window and
/// out of the way of the pointer; `None` when it has none.
pub fn background_layer(cx: &App) -> Option<AnyElement> {
    let theme = cx.theme();
    let config = if theme.mode.is_dark() { &theme.dark_theme } else { &theme.light_theme };
    let path = background_of(config.name.as_ref(), cx)?;
    Some(
        div()
            .absolute()
            .inset_0()
            .opacity(BACKGROUND_OPACITY)
            .child(img(path).size_full().object_fit(ObjectFit::Cover))
            .into_any_element(),
    )
}

/// The background image beside a theme file (`harbor.json` →
/// `harbor.png`), in the order a host looks for them.
pub fn background_beside(file: &Path) -> Option<PathBuf> {
    orbit_proto::BACKGROUND_EXTENSIONS.iter().map(|ext| file.with_extension(ext)).find(|p| p.is_file())
}

/// The theme whose name is `name`, from wherever it comes.
pub fn find(name: &str, cx: &App) -> Option<Rc<ThemeConfig>> {
    lookup(name, cx)
}

/// The theme a setting resolves to: an empty, unknown or wrong-mode name
/// falls back to Orbit's.
pub fn resolve(name: &str, dark: bool, cx: &App) -> SharedString {
    match lookup(name, cx) {
        Some(theme) if theme.mode.is_dark() == dark => theme.name.clone(),
        _ => (if dark { ORBIT_DARK } else { ORBIT_LIGHT }).into(),
    }
}

/// A theme by name: a bundled one, one a plugin adds (see
/// `crate::plugins`, which keeps them out of the registry so they can go
/// away again), or one of this computer's own (kept out for the same
/// reason).
fn lookup(name: &str, cx: &App) -> Option<Rc<ThemeConfig>> {
    ThemeRegistry::global(cx)
        .themes()
        .get(name)
        .cloned()
        .or_else(|| crate::plugins::theme(name, cx))
        .or_else(|| custom(cx).iter().flat_map(|f| f.themes.iter()).find(|t| t.name.as_ref() == name).cloned())
        .or_else(|| crate::host_themes::find(name, cx))
}

// ── Live preview ─────────────────────────────────────────────────────────

/// A look shown without saving it: themes for either half, and the half to
/// show (a dark theme previewed while the window is light shows dark).
#[derive(Clone, Default)]
pub struct Preview {
    pub light: Option<Rc<ThemeConfig>>,
    pub dark: Option<Rc<ThemeConfig>>,
    /// Show the dark half (`Some(true)`) or the light one, whatever the
    /// stored mode says.
    pub dark_mode: Option<bool>,
}

impl Preview {
    /// One theme, shown in its own mode.
    pub fn of(theme: Rc<ThemeConfig>) -> Self {
        let dark = theme.mode.is_dark();
        if dark { Self { dark: Some(theme), dark_mode: Some(true), ..Self::default() } } else { Self { light: Some(theme), dark_mode: Some(false), ..Self::default() } }
    }

    /// Whether this shows the same themes as `other` (by identity: an
    /// edited draft is a new theme).
    fn same(&self, other: &Preview) -> bool {
        let eq = |a: &Option<Rc<ThemeConfig>>, b: &Option<Rc<ThemeConfig>>| match (a, b) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        eq(&self.light, &other.light) && eq(&self.dark, &other.dark) && self.dark_mode == other.dark_mode
    }
}

#[derive(Default)]
struct PreviewSlot(Option<Preview>);

impl Global for PreviewSlot {}

/// Shows `preview` over the stored appearance, in every window, until
/// [`end_preview`]. Showing the same preview again does nothing.
pub fn preview(preview: Preview, cx: &mut App) {
    if cx.try_global::<PreviewSlot>().and_then(|s| s.0.as_ref()).is_some_and(|p| p.same(&preview)) {
        return;
    }
    cx.set_global(PreviewSlot(Some(preview)));
    crate::settings::reapply_theme(cx);
}

/// Puts the stored appearance back after a [`preview`].
pub fn end_preview(cx: &mut App) {
    if cx.try_global::<PreviewSlot>().is_some_and(|s| s.0.is_some()) {
        cx.set_global(PreviewSlot(None));
        crate::settings::reapply_theme(cx);
    }
}

/// A preview is showing.
pub fn previewing(cx: &App) -> bool {
    cx.try_global::<PreviewSlot>().is_some_and(|s| s.0.is_some())
}

/// Whether the stored appearance shows dark (System asks the window),
/// whatever a [`preview`] forces now.
pub fn stored_dark(cx: &App) -> bool {
    cx.try_global::<StoredDark>().map_or_else(|| cx.theme().mode.is_dark(), |s| s.0)
}

/// The mode the last [`apply`] resolved the stored settings to.
struct StoredDark(bool);

impl Global for StoredDark {}

/// Applies appearance settings to the theme and refreshes every window.
/// With `ColorMode::System`, `window` (when given) supplies the appearance.
/// A [`preview`] showing is laid over them.
pub fn apply(settings: &AppearanceSettings, window: Option<&mut Window>, cx: &mut App) {
    let light_name = resolve(&settings.light_theme, false, cx);
    let dark_name = resolve(&settings.dark_theme, true, cx);
    let shown = cx.try_global::<PreviewSlot>().and_then(|s| s.0.clone()).unwrap_or_default();
    let light = shown.light.clone().or_else(|| lookup(&light_name, cx));
    let dark = shown.dark.clone().or_else(|| lookup(&dark_name, cx));
    Theme::update(cx, |theme| {
        if let Some(light) = light {
            theme.light_theme = light;
        }
        if let Some(dark) = dark {
            theme.dark_theme = dark;
        }
    });
    // Debug builds: ORBIT_DEBUG_APPEARANCE=light|dark overrides the mode,
    // for screenshots in both themes whatever the desktop uses.
    let forced = if cfg!(debug_assertions) { std::env::var("ORBIT_DEBUG_APPEARANCE").ok() } else { None };
    let stored = match forced.as_deref() {
        Some("light") => ColorMode::Light,
        Some("dark") => ColorMode::Dark,
        _ => settings.mode,
    };
    // What the stored settings show, whatever a preview forces: the
    // palette and the cards mark the theme in use by it.
    let stored_is_dark = match stored {
        ColorMode::Light => false,
        ColorMode::Dark => true,
        ColorMode::System => {
            let appearance = window.as_ref().map(|w| w.appearance()).unwrap_or_else(|| cx.window_appearance());
            matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark)
        }
    };
    cx.set_global(StoredDark(stored_is_dark));
    let mode = match shown.dark_mode {
        Some(true) => ColorMode::Dark,
        Some(false) => ColorMode::Light,
        None => stored,
    };
    // Re-applies the config for the resulting mode, even when it is unchanged.
    match mode {
        ColorMode::System => Theme::sync_system_appearance(window, cx),
        ColorMode::Light => Theme::change(ThemeMode::Light, None, cx),
        ColorMode::Dark => Theme::change(ThemeMode::Dark, None, cx),
    }
    let scale = f32::from(settings.ui_scale) / 100.;
    let code = f32::from(settings.code_font_size);
    let fonts = crate::prefs::get(cx).fonts.clone();
    let defaults = cx.try_global::<DefaultFonts>().map(|d| (d.ui.clone(), d.mono.clone()));
    Theme::update(cx, |theme| {
        let config = if theme.mode.is_dark() { theme.dark_theme.clone() } else { theme.light_theme.clone() };
        // Zoom is one setting: the rem follows the base font.
        theme.font_size = px((base_font() * scale).round());
        theme.mono_font_size = px((code * scale).round());
        if config.radius.is_none() {
            theme.radius = px(RADIUS);
        }
        if config.radius_lg.is_none() {
            theme.radius_lg = px(RADIUS_LG);
        }
        // The user's family wins, then the theme file's, then GPUI Kit's.
        // Loading a theme only sets the families it names, so the fallback
        // is put back explicitly when the user clears theirs.
        if let Some((ui, mono)) = &defaults {
            theme.font_family = family(&fonts.interface, config.font_family.as_ref(), ui);
            theme.mono_font_family = family(&fonts.code, config.mono_font_family.as_ref(), mono);
        }
    });
    let terminal = orbit_terminal::TerminalFont {
        family: (!fonts.terminal.trim().is_empty()).then(|| fonts.terminal.trim().to_owned().into()),
        size: Some(px((f32::from(settings.terminal_font()) * scale).round())),
    };
    if cx.try_global::<orbit_terminal::TerminalFont>() != Some(&terminal) {
        cx.set_global(terminal);
        cx.refresh_windows();
    }
}

/// The family for one role: the user's choice, the theme file's, or the
/// default.
fn family(chosen: &str, theme: Option<&SharedString>, default: &SharedString) -> SharedString {
    match chosen.trim() {
        "" => theme.unwrap_or(default).clone(),
        name => name.to_owned().into(),
    }
}

// ── Custom themes ────────────────────────────────────────────────────────

/// The folder of this computer's own themes, under the client's data folder.
pub const THEMES_DIR: &str = "themes";

/// One custom theme file: a family of one or more themes.
#[derive(Clone, Debug)]
pub struct CustomFile {
    pub path: PathBuf,
    /// The family's name (the file's `name`, else its first theme's).
    pub name: SharedString,
    pub themes: Vec<Rc<ThemeConfig>>,
}

#[derive(Default)]
struct CustomThemes {
    dir: PathBuf,
    files: Rc<Vec<CustomFile>>,
    /// Theme name → the background image beside its file.
    backgrounds: std::collections::HashMap<SharedString, PathBuf>,
    /// What the folder looked like when it was read.
    stamp: Vec<(PathBuf, Option<SystemTime>)>,
}

impl Global for CustomThemes {}

/// Reads this computer's themes from `<data_dir>/themes/`. Call once at
/// start, after [`install`].
pub fn load_custom(data_dir: &Path, cx: &mut App) {
    cx.set_global(CustomThemes { dir: data_dir.join(THEMES_DIR), ..CustomThemes::default() });
    reload_custom(cx);
}

/// The folder custom themes live in.
pub fn custom_dir(cx: &App) -> PathBuf {
    cx.try_global::<CustomThemes>().map(|c| c.dir.clone()).unwrap_or_else(|| PathBuf::from(THEMES_DIR))
}

/// This computer's own themes, by file, in name order.
pub fn custom(cx: &App) -> Rc<Vec<CustomFile>> {
    cx.try_global::<CustomThemes>().map(|c| c.files.clone()).unwrap_or_default()
}

/// Reads the folder again when a file was added, changed or removed since
/// the last read (the window came back to the front); true when it did.
pub fn reload_custom_if_changed(cx: &mut App) -> bool {
    let Some(state) = cx.try_global::<CustomThemes>() else { return false };
    if folder_stamp(&state.dir) == state.stamp {
        return false;
    }
    reload_custom(cx);
    true
}

/// Reads the folder and shows what it holds now, in every window.
pub fn reload_custom(cx: &mut App) {
    let Some(dir) = cx.try_global::<CustomThemes>().map(|c| c.dir.clone()) else { return };
    let stamp = folder_stamp(&dir);
    let taken = |name: &str| ThemeRegistry::global(cx).themes().contains_key(name) || crate::plugins::theme(name, cx).is_some();
    let files = read_custom_dir(&dir, &taken);
    let backgrounds = files
        .iter()
        .filter_map(|f| background_beside(&f.path).map(|b| (f, b)))
        .flat_map(|(f, b)| f.themes.iter().map(move |t| (t.name.clone(), b.clone())))
        .collect();
    let state = cx.global_mut::<CustomThemes>();
    state.files = Rc::new(files);
    state.backgrounds = backgrounds;
    state.stamp = stamp;
    // A theme in use may have changed or gone.
    crate::settings::reapply_theme(cx);
}

/// The JSON files in `dir` and when each last changed, in name order.
fn folder_stamp(dir: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(PathBuf, Option<SystemTime>)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()).is_some_and(|x| x == "json" || orbit_proto::BACKGROUND_EXTENSIONS.contains(&x)))
        .map(|p| {
            let modified = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
            (p, modified)
        })
        .collect();
    out.sort();
    out
}

/// Parses every theme file in `dir`. A file that doesn't parse, and a
/// theme whose name another source already uses (`taken`) or an earlier
/// file took, are left out with a warning.
fn read_custom_dir(dir: &Path, taken: &dyn Fn(&str) -> bool) -> Vec<CustomFile> {
    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (path, _) in folder_stamp(dir) {
        let set = match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| parse_set(&t)) {
            Ok(set) => set,
            Err(err) => {
                log::warn!("custom theme {} doesn’t load: {err}", path.display());
                continue;
            }
        };
        let mut themes = Vec::new();
        for theme in set.themes {
            if theme.name.trim().is_empty() || taken(&theme.name) || !seen.insert(theme.name.clone()) {
                log::warn!("custom theme {}: “{}” is empty or taken; skipped", path.display(), theme.name);
                continue;
            }
            themes.push(Rc::new(theme));
        }
        if themes.is_empty() {
            continue;
        }
        let name = if set.name.trim().is_empty() { themes[0].name.clone() } else { set.name.clone() };
        files.push(CustomFile { path, name, themes });
    }
    files.sort_by_key(|f| f.name.to_lowercase());
    files
}

/// A GPUI Kit theme file.
pub fn parse_set(text: &str) -> Result<ThemeSet, String> {
    sonic_rs::from_str::<ThemeSet>(text).map_err(|e| e.to_string())
}

/// Every font family installed on this computer, sorted, without GPUI's
/// virtual names (`.SystemUIFont`), which are not choices of their own.
pub fn installed_families(cx: &App) -> Vec<SharedString> {
    let mut names: Vec<String> = cx.text_system().all_font_names().into_iter().filter(|n| !n.starts_with('.')).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names.into_iter().map(SharedString::from).collect()
}

/// [`BASE_FONT`], or in debug builds `ORBIT_DEBUG_BASE_FONT` when it is set.
fn base_font() -> f32 {
    let debug = if cfg!(debug_assertions) { std::env::var("ORBIT_DEBUG_BASE_FONT").ok() } else { None };
    debug.and_then(|v| v.parse::<f32>().ok()).filter(|v| (10.0..=24.0).contains(v)).unwrap_or(BASE_FONT)
}

/// The corner radius of a surface that floats above the window: the
/// composer, Orbit's own popovers and its dialogs. It is the theme's `xl`
/// tier (16px at Orbit's 8px radius), so a theme that squares its corners
/// squares these too. Rows and cards inside the window keep `radius_lg`.
pub fn radius_float(cx: &App) -> Pixels {
    cx.theme().radius_tokens().xl
}

/// The hover fill of a row in the sidebar (threads, sections, projects,
/// destinations): a lighter step of its selected fill, so hover never reads
/// as selection. One value, so every sidebar row answers the pointer alike.
pub fn sidebar_hover(theme: &Theme) -> Hsla {
    theme.sidebar_accent.opacity(0.6)
}

/// Ink of [`elevation`]'s two layers, in light and dark themes. A dark
/// page needs more: a black shadow barely shows on it.
const CONTACT_INK: (f32, f32) = (0.10, 0.32);
const AMBIENT_INK: (f32, f32) = (0.08, 0.36);

/// The elevation of a floating surface, in two tones: a tight contact
/// shadow that grounds its edge and a soft ambient one that lifts it off
/// the page. Blur radii are the gaussian's deviation (half a CSS blur).
/// Empty when the theme turns shadows off.
pub fn elevation(cx: &App) -> Vec<BoxShadow> {
    let theme = cx.theme();
    if !theme.shadow {
        return Vec::new();
    }
    let dark = theme.mode.is_dark();
    let ink = |(light, dark_ink): (f32, f32)| hsla(0., 0., 0., if dark { dark_ink } else { light });
    vec![
        BoxShadow::new(px(0.), px(1.), ink(CONTACT_INK)).blur_radius(px(1.)),
        BoxShadow::new(px(0.), px(8.), ink(AMBIENT_INK)).blur_radius(px(10.)).spread_radius(px(-4.)),
    ]
}
