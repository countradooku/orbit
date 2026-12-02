//! VS Code colour themes as GPUI Kit themes.
//!
//! A VS Code theme names workbench colours (`editor.background`,
//! `sideBar.background`, `button.background`…). The page, the accent and
//! the surfaces map onto GPUI Kit's roles; every role the theme leaves out
//! is solved from its background and accent ([`super::contrast::derive`]),
//! and text the theme gives is kept only where it reads on its surface.
//! Translucent colours are laid over the surface they sit on, since GPUI
//! Kit roles are drawn on their own.

use std::collections::BTreeMap;

use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};

use super::contrast::{self, Rgb, contrast, derive, is_dark, readable_on};

/// A theme read from a VS Code theme file: its name, whether it is dark,
/// and its colours by GPUI Kit key.
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    pub name: String,
    pub dark: bool,
    pub colors: BTreeMap<&'static str, String>,
    /// Code colours from the theme's `tokenColors`, by GPUI Kit syntax key.
    pub syntax: BTreeMap<&'static str, TokenStyle>,
    /// The editor's page and text, for code blocks.
    pub editor: Option<(String, String)>,
}

/// One syntax colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenStyle {
    pub color: String,
    pub italic: bool,
    pub bold: bool,
}

/// GPUI Kit's syntax keys and the TextMate scopes that colour them, most
/// fitting first.
const SYNTAX_SCOPES: &[(&str, &[&str])] = &[
    ("comment", &["comment"]),
    ("comment.doc", &["comment.block.documentation", "comment.block", "comment"]),
    ("string", &["string"]),
    ("string.escape", &["constant.character.escape", "string"]),
    ("string.regex", &["string.regexp", "string"]),
    ("string.special", &["string.other", "string"]),
    ("string.special.symbol", &["constant.other.symbol", "string"]),
    ("number", &["constant.numeric", "constant"]),
    ("boolean", &["constant.language.boolean", "constant.language", "constant"]),
    ("constant", &["constant.other", "variable.other.constant", "constant"]),
    ("keyword", &["keyword", "storage"]),
    ("operator", &["keyword.operator", "keyword"]),
    ("function", &["entity.name.function", "support.function", "meta.function-call"]),
    ("constructor", &["entity.name.function.constructor", "entity.name.type.class", "entity.name.class", "entity.name.function"]),
    ("type", &["entity.name.type", "support.type", "support.class", "storage.type"]),
    ("enum", &["entity.name.type.enum", "entity.name.type"]),
    ("variant", &["variable.other.enummember", "constant.other.enum", "constant"]),
    ("tag", &["entity.name.tag"]),
    ("attribute", &["entity.other.attribute-name"]),
    ("property", &["variable.other.property", "support.type.property-name", "meta.property-name", "variable.other.object.property", "variable"]),
    ("variable", &["variable.other", "variable"]),
    ("variable.special", &["variable.language", "variable.parameter", "variable"]),
    ("namespace", &["entity.name.namespace", "entity.name.module", "entity.name.type"]),
    ("label", &["entity.name.label", "entity.name"]),
    ("preproc", &["meta.preprocessor", "keyword.control.directive", "keyword"]),
    ("punctuation", &["punctuation"]),
    ("punctuation.bracket", &["punctuation.definition.block", "punctuation.section", "meta.brace", "punctuation"]),
    ("punctuation.delimiter", &["punctuation.separator", "punctuation.terminator", "punctuation"]),
    ("punctuation.special", &["punctuation.definition.template-expression", "punctuation.special", "punctuation"]),
    ("punctuation.list_marker", &["punctuation.definition.list", "markup.list", "punctuation"]),
    ("title", &["markup.heading", "entity.name.section"]),
    ("emphasis", &["markup.italic"]),
    ("emphasis.strong", &["markup.bold"]),
    ("link_text", &["markup.underline.link", "string.other.link"]),
    ("link_uri", &["markup.underline.link"]),
    ("text.literal", &["markup.inline.raw", "markup.raw"]),
    ("embedded", &["meta.embedded", "source"]),
];

/// The `tokenColors` rules: each scope selector with its style, in order.
fn token_rules(value: &sonic_rs::Value) -> Vec<(String, TokenStyle)> {
    let Some(rules) = value.get("tokenColors").and_then(|t| t.as_array()) else { return Vec::new() };
    let mut out = Vec::new();
    for rule in rules.iter() {
        let Some(settings) = rule.get("settings") else { continue };
        let Some(color) = settings.get("foreground").and_then(|c| c.as_str()).and_then(Rgb::parse_hex) else { continue };
        let font = settings.get("fontStyle").and_then(|f| f.as_str()).unwrap_or("");
        let style = TokenStyle { color: color.hex(), italic: font.contains("italic"), bold: font.contains("bold") };
        let scopes: Vec<String> = match rule.get("scope") {
            Some(s) if s.is_str() => s.as_str().unwrap_or("").split(',').map(|p| p.trim().to_owned()).collect(),
            Some(s) if s.is_array() => s.as_array().map(|a| a.iter().filter_map(|v| v.as_str()).map(|p| p.trim().to_owned()).collect()).unwrap_or_default(),
            _ => Vec::new(),
        };
        for scope in scopes {
            // A descendant selector (`meta.class entity.name`) counts by its
            // last part.
            if let Some(last) = scope.split_whitespace().last().filter(|s| !s.is_empty()) {
                out.push((last.to_owned(), style.clone()));
            }
        }
    }
    out
}

/// The syntax colours: for each key, the rule whose selector matches its
/// most fitting scope most closely (a selector matches a scope it equals
/// or prefixes at a dot); a later rule wins a tie, as in VS Code.
pub fn syntax(value: &sonic_rs::Value) -> BTreeMap<&'static str, TokenStyle> {
    let rules = token_rules(value);
    let mut out = BTreeMap::new();
    for (key, scopes) in SYNTAX_SCOPES {
        'scopes: for scope in *scopes {
            let mut best: Option<(usize, &TokenStyle)> = None;
            for (selector, style) in &rules {
                let matches = scope == selector || scope.starts_with(&format!("{selector}."));
                if matches && best.is_none_or(|(len, _)| selector.len() >= len) {
                    best = Some((selector.len(), style));
                }
            }
            if let Some((_, style)) = best {
                out.insert(*key, style.clone());
                break 'scopes;
            }
        }
    }
    out
}

/// Whether `value` looks like a VS Code theme: workbench colours with dotted
/// names, or token colours.
pub fn is_vscode(value: &sonic_rs::Value) -> bool {
    if value.get("themes").is_some_and(|t| t.is_array()) {
        return false;
    }
    let dotted = value.get("colors").and_then(|c| c.as_object()).is_some_and(|o| o.iter().any(|(k, _)| k.contains('.')));
    dotted || value.get("tokenColors").is_some_and(|t| t.is_array())
}

/// `editorGroup-header` → "Editor Group Header"; a name with spaces is kept.
pub fn humanize(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains(char::is_whitespace) || !trimmed.contains(['-', '_', '.']) {
        return trimmed.to_owned();
    }
    trimmed
        .split(['-', '_', '.'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Reads a VS Code theme (already parsed). Fails when it has no editor
/// background to build from.
pub fn import(value: &sonic_rs::Value) -> Result<Imported, String> {
    let colors = value.get("colors").and_then(|c| c.as_object());
    let raw = |key: &str| -> Option<Rgb> { colors?.get(&key).and_then(|v| v.as_str()).and_then(Rgb::parse_hex) };
    let pick = |keys: &[&str]| keys.iter().find_map(|k| raw(k));
    let Some(page) = pick(&["editor.background", "editorPane.background"]) else {
        return Err("That VS Code theme has no “editor.background” color, so there is nothing to build a theme from.".into());
    };
    let page = page.with_alpha(1.);
    let dark = match value.get("type").and_then(|t| t.as_str()).map(str::to_lowercase).as_deref() {
        Some("light" | "hc-light") => false,
        Some("dark" | "hc-black") => true,
        _ => is_dark(page),
    };
    // A colour the theme names, laid over the page.
    let solid = |keys: &[&str]| pick(keys).map(|c| c.over(page));
    let stands_apart = |a: Rgb, b: Rgb| contrast(a, b) >= 1.1;

    // The accent: the first of the usual accent colours that shows on the page.
    let accent = ["button.background", "focusBorder", "textLink.foreground", "activityBarBadge.background", "progressBar.background", "badge.background"]
        .iter()
        .filter_map(|k| raw(k).map(|c| c.over(page)))
        .find(|c| stands_apart(*c, page))
        .unwrap_or(if dark { Rgb::parse_hex("#6b5cf0").unwrap_or(Rgb::WHITE) } else { Rgb::parse_hex("#5b4ff0").unwrap_or(Rgb::BLACK) });
    let mut roles: BTreeMap<&'static str, Rgb> = derive(page, accent).into_iter().collect();
    let surface = |roles: &BTreeMap<&'static str, Rgb>, key: &str| roles.get(key).copied().unwrap_or(page);

    // Surfaces the theme names.
    for (role, keys) in [
        ("sidebar.background", &["sideBar.background", "activityBar.background"][..]),
        ("sidebar.border", &["sideBar.border", "panel.border"]),
        ("title_bar.background", &["titleBar.activeBackground"]),
        ("title_bar.border", &["titleBar.border"]),
        ("status_bar.background", &["statusBar.background"]),
        ("border", &["panel.border", "editorGroup.border", "contrastBorder", "sideBar.border"]),
        ("popover.background", &["menu.background", "quickInput.background", "editorWidget.background", "dropdown.background"]),
        ("group_box.background", &["editorWidget.background", "sideBar.background"]),
        ("accent.background", &["list.hoverBackground"]),
        ("list.hover.background", &["list.hoverBackground"]),
        ("list.active.background", &["list.activeSelectionBackground", "list.inactiveSelectionBackground"]),
        ("table.hover.background", &["list.hoverBackground"]),
        ("table.active.background", &["list.activeSelectionBackground"]),
        ("secondary.background", &["button.secondaryBackground"]),
        ("selection.background", &["editor.selectionBackground"]),
        ("tab_bar.background", &["editorGroupHeader.tabsBackground"]),
        ("tab.background", &["tab.inactiveBackground"]),
        ("tab.active.background", &["tab.activeBackground"]),
        ("scrollbar.thumb.background", &["scrollbarSlider.background"]),
        ("scrollbar.thumb.hover.background", &["scrollbarSlider.hoverBackground"]),
    ] {
        if let Some(color) = solid(keys) {
            roles.insert(role, color);
        }
    }
    // Lines between surfaces must show; a theme without borders gets the
    // derived ones.
    if let Some(input) = solid(&["input.border", "input.background", "dropdown.border"]).filter(|c| stands_apart(*c, page)) {
        roles.insert("input.border", input);
    }
    if let Some(ring) = solid(&["focusBorder"]).filter(|c| stands_apart(*c, page)) {
        roles.insert("ring", ring);
    }
    if let Some(caret) = solid(&["editorCursor.foreground"]).filter(|c| stands_apart(*c, page)) {
        roles.insert("caret", caret);
    }
    if let Some(hover) = solid(&["button.hoverBackground"]) {
        roles.insert("primary.hover.background", hover);
    }

    // Text the theme names, kept where it reads (4.5:1) on its surface.
    let text = |roles: &mut BTreeMap<&'static str, Rgb>, role: &'static str, on: &str, keys: &[&str]| {
        let fill = surface(roles, on);
        if let Some(color) = pick(keys).map(|c| c.over(fill)).filter(|c| contrast(*c, fill) >= 4.5) {
            roles.insert(role, color);
        }
    };
    text(&mut roles, "foreground", "background", &["editor.foreground", "foreground"]);
    text(&mut roles, "muted.foreground", "background", &["descriptionForeground", "disabledForeground"]);
    text(&mut roles, "sidebar.foreground", "sidebar.background", &["sideBar.foreground", "foreground"]);
    text(&mut roles, "popover.foreground", "popover.background", &["menu.foreground", "editorWidget.foreground", "foreground"]);
    text(&mut roles, "accent.foreground", "accent.background", &["list.hoverForeground", "foreground"]);
    text(&mut roles, "secondary.foreground", "secondary.background", &["button.secondaryForeground"]);
    text(&mut roles, "primary.foreground", "primary.background", &["button.foreground"]);
    text(&mut roles, "tab.foreground", "tab.background", &["tab.inactiveForeground"]);
    text(&mut roles, "tab.active.foreground", "tab.active.background", &["tab.activeForeground"]);
    text(&mut roles, "link", "background", &["textLink.foreground"]);
    // Status colours fill controls too: a dim one is lightened along its
    // hue rather than swapped.
    for (role, keys) in [
        ("danger.background", &["errorForeground", "editorError.foreground"][..]),
        ("warning.background", &["editorWarning.foreground"]),
        ("info.background", &["editorInfo.foreground"]),
        ("success.background", &["gitDecoration.addedResourceForeground", "terminal.ansiGreen"]),
    ] {
        if let Some(color) = solid(keys).filter(|c| stands_apart(*c, page)) {
            let fill = readable_on(color, page, 3.);
            roles.insert(role, fill);
            let fg_key = match role {
                "danger.background" => "danger.foreground",
                "warning.background" => "warning.foreground",
                "info.background" => "info.foreground",
                _ => "success.foreground",
            };
            roles.insert(fg_key, contrast::foreground_for(fill));
        }
    }
    let name = ["displayName", "name"]
        .iter()
        .filter_map(|k| value.get(k).and_then(|v| v.as_str()))
        .map(humanize)
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| "VS Code theme".to_owned());
    let editor = Some((page.hex(), pick(&["editor.foreground", "foreground"]).map(|c| c.over(page)).unwrap_or(if dark { Rgb::WHITE } else { Rgb::BLACK }).hex()));
    Ok(Imported {
        name: name.chars().take(48).collect(),
        dark,
        colors: roles.into_iter().map(|(k, v)| (k, v.hex())).collect(),
        syntax: syntax(value),
        editor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small VS Code theme written for this test: a dark page, a teal
    /// button, a sidebar, a translucent hover, text too dim to keep, and
    /// comments and a trailing comma as VS Code allows.
    const FIXTURE: &str = r##"{
        // Written by hand for Orbit's tests.
        "name": "harbor-night",
        "type": "dark",
        "colors": {
            "editor.background": "#101820",
            "editor.foreground": "#d8dee9",
            "sideBar.background": "#0b1218",
            "sideBar.foreground": "#9aa5b1",
            "button.background": "#2a9d8f",
            "button.foreground": "#ffffff",
            "list.hoverBackground": "#ffffff1a",
            "descriptionForeground": "#30363d",
            "editorError.foreground": "#ff5555",
            "panel.border": "#1f2a33",
        },
        "tokenColors": []
    }"##;

    fn fixture() -> Imported {
        let text = crate::keymap::strip_jsonc(FIXTURE);
        let value: sonic_rs::Value = sonic_rs::from_str(&text).expect("fixture parses");
        assert!(is_vscode(&value));
        import(&value).expect("fixture imports")
    }

    fn rgb(imported: &Imported, key: &str) -> Rgb {
        Rgb::parse_hex(imported.colors.get(key).unwrap_or_else(|| panic!("no {key}"))).unwrap()
    }

    #[test]
    fn workbench_colours_map_to_roles() {
        let theme = fixture();
        assert_eq!(theme.name, "Harbor Night");
        assert!(theme.dark);
        assert_eq!(theme.colors["background"], "#101820");
        assert_eq!(theme.colors["foreground"], "#d8dee9");
        assert_eq!(theme.colors["sidebar.background"], "#0b1218");
        assert_eq!(theme.colors["primary.background"], "#2a9d8f", "the button is the accent");
        assert_eq!(theme.colors["border"], "#1f2a33");
        // A translucent hover is laid over the page.
        assert_eq!(theme.colors["list.hover.background"], Rgb::parse_hex("#ffffff1a").unwrap().over(Rgb::parse_hex("#101820").unwrap()).hex());
    }

    #[test]
    fn unreadable_text_is_solved_instead_of_kept() {
        let theme = fixture();
        // #30363d on #101820 is far below 4.5:1: the derived muted text stays.
        assert_ne!(theme.colors["muted.foreground"], "#30363d");
        assert!(contrast(rgb(&theme, "muted.foreground"), rgb(&theme, "background")) >= 4.5);
        // Everything the theme left out is filled in and readable.
        assert!(contrast(rgb(&theme, "popover.foreground"), rgb(&theme, "popover.background")) >= 4.5);
        assert!(contrast(rgb(&theme, "danger.background"), rgb(&theme, "background")) >= 3.);
    }

    #[test]
    fn a_theme_without_a_page_colour_is_refused_and_others_are_not_vscode() {
        let value: sonic_rs::Value = sonic_rs::from_str(r##"{"colors": {"sideBar.background": "#000000"}}"##).unwrap();
        assert!(import(&value).is_err());
        let kit: sonic_rs::Value = sonic_rs::from_str(r#"{"name": "x", "themes": []}"#).unwrap();
        assert!(!is_vscode(&kit));
    }

    #[test]
    fn names_read_like_names() {
        assert_eq!(humanize("one-dark-pro"), "One Dark Pro");
        assert_eq!(humanize("Solarized Light"), "Solarized Light");
        assert_eq!(humanize("dracula"), "dracula");
    }

    #[test]
    fn a_light_theme_without_a_type_is_read_by_its_page() {
        let value: sonic_rs::Value = sonic_rs::from_str(r##"{"name": "paper", "colors": {"editor.background": "#fafafa", "focusBorder": "#0066cc"}}"##).unwrap();
        let theme = import(&value).unwrap();
        assert!(!theme.dark);
        assert_eq!(theme.colors["ring"], "#0066cc");
    }

    /// Token rules written for this test, VS Code style: a string scope, a
    /// list, a comma list, a descendant selector and a more specific rule.
    const TOKENS: &str = r##"{
        "name": "harbor-tokens",
        "colors": { "editor.background": "#101820", "editor.foreground": "#d8dee9" },
        "tokenColors": [
            { "settings": { "foreground": "#d8dee9" } },
            { "scope": "comment", "settings": { "foreground": "#5c6773", "fontStyle": "italic" } },
            { "scope": ["string", "string.quoted"], "settings": { "foreground": "#a3be8c" } },
            { "scope": "keyword, storage.type", "settings": { "foreground": "#81a1c1", "fontStyle": "bold" } },
            { "scope": "keyword.operator", "settings": { "foreground": "#88c0d0" } },
            { "scope": "meta.function entity.name.function", "settings": { "foreground": "#ebcb8b" } },
            { "scope": "constant.numeric", "settings": { "foreground": "#b48ead" } }
        ]
    }"##;

    #[test]
    fn token_colours_become_syntax_colours_by_the_closest_scope() {
        let value: sonic_rs::Value = sonic_rs::from_str(TOKENS).unwrap();
        let imported = import(&value).unwrap();
        let s = &imported.syntax;
        assert_eq!(s["comment"], TokenStyle { color: "#5c6773".into(), italic: true, bold: false });
        assert_eq!(s["comment.doc"].color, "#5c6773", "falls back to comment");
        assert_eq!(s["string"].color, "#a3be8c");
        assert_eq!(s["string.escape"].color, "#a3be8c");
        assert!(s["keyword"].bold);
        assert_eq!(s["operator"].color, "#88c0d0", "the more specific rule wins");
        assert_eq!(s["type"].color, "#81a1c1", "storage.type from the comma list");
        assert_eq!(s["function"].color, "#ebcb8b", "a descendant selector counts by its last part");
        assert_eq!(s["number"].color, "#b48ead");
        assert!(!s.contains_key("tag"), "nothing names tags");
        assert_eq!(imported.editor, Some(("#101820".into(), "#d8dee9".into())));
    }
}
