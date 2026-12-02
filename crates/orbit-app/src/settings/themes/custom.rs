//! This computer's own theme files: what duplicating, importing, exporting
//! and saving a theme writes. Each file is a GPUI Kit theme set holding one
//! family (`crate::theme` reads the folder).
//!
//! Everything here but [`write`] and [`remove`] is pure, so it is tested
//! without a window.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use gpui_kit::component::{ThemeConfig, ThemeMode, ThemeSet};
use sonic_rs::{JsonValueMutTrait as _, JsonValueTrait as _};

use super::family::Family;
use super::vscode;

/// A name for a new theme: `base`, else `base 2`, `base 3`… until `taken`
/// says no.
pub fn unique_name(base: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let base = base.trim();
    if !taken(base) {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base} {n}")).find(|name| !taken(name)).unwrap_or_else(|| base.to_owned())
}

/// A file name for a family: its name in lowercase words joined by `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for word in name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&word.to_lowercase());
    }
    if out.is_empty() { "theme".into() } else { out }
}

/// A path in `dir` for a new file named after `name` that no file has.
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    let stem = slug(name);
    let mut path = dir.join(format!("{stem}.json"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.json"));
        n += 1;
    }
    path
}

/// The set a family is, for export.
pub fn set_of(family: &Family) -> ThemeSet {
    let mut set = ThemeSet::default();
    set.name = family.name.clone();
    set.themes = family.variants.iter().map(|v| (*v.theme).clone()).collect();
    set
}

/// A copy of `family` under a new name (`Ayu copy`), its themes renamed
/// after it (`Ayu copy Light`).
pub fn duplicate(family: &Family, taken: &dyn Fn(&str) -> bool) -> ThemeSet {
    let name = unique_name(&format!("{} copy", family.name), &|n| {
        taken(n) || family.variants.iter().any(|v| taken(&format!("{n} {}", v.label)))
    });
    let mut set = ThemeSet::default();
    set.name = name.clone().into();
    set.themes = family
        .variants
        .iter()
        .map(|v| {
            let mut theme = (*v.theme).clone();
            theme.name = format!("{name} {}", v.label).into();
            theme.is_default = false;
            theme
        })
        .collect();
    set
}

/// A theme set as a file: pretty JSON without the roles left unset.
pub fn to_json(set: &ThemeSet) -> Result<String, String> {
    let mut value = sonic_rs::to_value(set).map_err(|e| e.to_string())?;
    drop_nulls(&mut value);
    sonic_rs::to_string_pretty(&value).map_err(|e| e.to_string())
}

fn drop_nulls(value: &mut sonic_rs::Value) {
    if let Some(object) = value.as_object_mut() {
        object.retain(|_, v| !v.is_null());
        for (_, v) in object.iter_mut() {
            drop_nulls(v);
        }
    } else if let Some(array) = value.as_array_mut() {
        for v in array.iter_mut() {
            drop_nulls(v);
        }
    }
}

/// Writes `set` to `path` whole: a reader never sees half a file.
pub fn write(path: &Path, set: &ThemeSet) -> Result<(), String> {
    let json = to_json(set)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Couldn’t create {}: {e}", dir.display()))?;
    }
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, json).map_err(|e| format!("Couldn’t write {}: {e}", path.display()))?;
    std::fs::rename(&partial, path).map_err(|e| format!("Couldn’t write {}: {e}", path.display()))
}

/// Deletes a theme file.
pub fn remove(path: &Path) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|e| format!("Couldn’t remove {}: {e}", path.display()))
}

/// The value of one role (`sidebar.background`) in a theme.
pub fn color(theme: &ThemeConfig, key: &str) -> Option<String> {
    let value = sonic_rs::to_value(&theme.colors).ok()?;
    value.get(key).and_then(|v| v.as_str()).map(str::to_owned)
}

/// Sets roles of a theme by key; `None` clears one (GPUI Kit's default
/// applies). Unknown keys are ignored.
pub fn set_colors<'a>(theme: &mut ThemeConfig, colors: impl IntoIterator<Item = (&'a str, Option<String>)>) {
    let Ok(mut value) = sonic_rs::to_value(&theme.colors) else { return };
    if let Some(object) = value.as_object_mut() {
        for (key, color) in colors {
            if object.get(&key).is_none() {
                continue;
            }
            match color {
                Some(color) => {
                    object.insert(key, color.as_str());
                }
                None => {
                    object.insert(key, sonic_rs::Value::new());
                }
            }
        }
    }
    if let Ok(colors) = sonic_rs::from_value(&value) {
        theme.colors = colors;
    }
}

/// A theme named `name` with these colours.
pub fn theme_from(name: &str, dark: bool, colors: &BTreeMap<&str, String>) -> ThemeConfig {
    let mut theme = ThemeConfig::default();
    theme.name = name.to_owned().into();
    theme.mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
    set_colors(&mut theme, colors.iter().map(|(k, v)| (*k, Some(v.clone()))));
    theme
}

/// Gives `theme` the code colours of an imported VS Code theme (its
/// `tokenColors`) and its editor page, so code reads as in VS Code.
pub fn set_syntax(theme: &mut ThemeConfig, imported: &vscode::Imported) {
    if imported.syntax.is_empty() {
        return;
    }
    let mut syntax = sonic_rs::Object::new();
    for (key, style) in &imported.syntax {
        let mut entry = sonic_rs::Object::new();
        entry.insert("color", style.color.as_str());
        if style.italic {
            entry.insert("font_style", "italic");
        }
        if style.bold {
            entry.insert("font_weight", 700);
        }
        syntax.insert(key, entry);
    }
    let mut highlight = sonic_rs::Object::new();
    if let Some((page, text)) = &imported.editor {
        highlight.insert("editor.background", page.as_str());
        highlight.insert("editor.foreground", text.as_str());
    }
    highlight.insert("syntax", syntax);
    let Ok(mut value) = sonic_rs::to_value(&*theme) else { return };
    if let Some(object) = value.as_object_mut() {
        object.insert("highlight", highlight);
    }
    match sonic_rs::from_value::<ThemeConfig>(&value) {
        Ok(with) => *theme = with,
        Err(e) => log::warn!("imported theme: its code colours don’t read ({e})"),
    }
}

/// What an imported file was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
    Kit,
    VsCode,
}

/// Reads a GPUI Kit theme file or a VS Code theme (comments and trailing
/// commas allowed) into a set ready to save, renamed where a name is
/// `taken`.
pub fn import(text: &str, taken: &dyn Fn(&str) -> bool) -> Result<(ThemeSet, ImportKind), String> {
    let plain = crate::keymap::strip_jsonc(text);
    let value: sonic_rs::Value = sonic_rs::from_str(&plain).map_err(|_| "That file isn’t valid JSON.".to_owned())?;
    if !value.is_object() {
        return Err("A theme file holds one JSON object.".into());
    }
    if vscode::is_vscode(&value) {
        let imported = vscode::import(&value)?;
        let name = unique_name(&imported.name, taken);
        let mut set = ThemeSet::default();
        set.name = name.clone().into();
        let mut theme = theme_from(&name, imported.dark, &imported.colors);
        set_syntax(&mut theme, &imported);
        set.themes = vec![theme];
        return Ok((set, ImportKind::VsCode));
    }
    if value.get("themes").is_some_and(|t| t.is_array()) {
        let mut set: ThemeSet = sonic_rs::from_value(&value).map_err(|e| format!("That GPUI Kit theme doesn’t read: {e}"))?;
        set.themes.retain(|t| !t.name.trim().is_empty());
        if set.themes.is_empty() {
            return Err("That theme file has no themes in it.".into());
        }
        // Renamed in one go so the variants keep one suffix.
        let clash = set.themes.iter().any(|t| taken(&t.name));
        let base = if set.name.trim().is_empty() { set.themes[0].name.to_string() } else { set.name.to_string() };
        if clash {
            let name = unique_name(&base, &|n| set.themes.iter().any(|t| taken(&rename(&t.name, &base, n))));
            for theme in &mut set.themes {
                theme.name = rename(&theme.name, &base, &name).into();
            }
            set.name = name.into();
        } else if set.name.trim().is_empty() {
            set.name = base.into();
        }
        for theme in &mut set.themes {
            theme.is_default = false;
        }
        return Ok((set, ImportKind::Kit));
    }
    Err("That file isn’t a GPUI Kit or VS Code theme.".into())
}

/// `theme` with the family name `from` it starts with replaced by `to`, or
/// `to` put in front.
fn rename(theme: &str, from: &str, to: &str) -> String {
    match theme.strip_prefix(from) {
        Some(rest) => format!("{to}{rest}"),
        None => format!("{to} {theme}"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::family::{Source, Variant};
    use super::*;
    use std::rc::Rc;

    fn theme(name: &str, dark: bool) -> Rc<ThemeConfig> {
        let mut t = ThemeConfig::default();
        t.name = name.to_owned().into();
        t.mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
        t.colors.background = Some(if dark { "#101010" } else { "#fafafa" }.into());
        Rc::new(t)
    }

    fn ayu() -> Family {
        Family {
            key: "bundled:Ayu".into(),
            name: "Ayu".into(),
            source: Source::Bundled,
            variants: vec![
                Variant { theme: theme("Ayu Light", false), label: "Light".into() },
                Variant { theme: theme("Ayu Dark", true), label: "Dark".into() },
            ],
        }
    }

    #[test]
    fn names_and_paths_never_clash() {
        let taken = |n: &str| ["Ayu copy", "Ayu copy 2"].contains(&n);
        assert_eq!(unique_name("Ayu copy", &taken), "Ayu copy 3");
        assert_eq!(unique_name("Fresh", &taken), "Fresh");
        assert_eq!(slug("Tokyo Night (mine)"), "tokyo-night-mine");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ayu-copy.json"), "{}").unwrap();
        assert_eq!(free_path(dir.path(), "Ayu copy"), dir.path().join("ayu-copy-2.json"));
    }

    #[test]
    fn a_duplicate_is_renamed_with_its_variants() {
        let set = duplicate(&ayu(), &|n| n == "Ayu copy Light");
        assert_eq!(set.name, "Ayu copy 2");
        let names: Vec<&str> = set.themes.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(names, ["Ayu copy 2 Light", "Ayu copy 2 Dark"]);
        assert_eq!(set.themes[1].colors.background.as_deref(), Some("#101010"));
    }

    #[test]
    fn a_saved_set_reads_back_without_unset_roles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("themes").join("ayu.json");
        write(&path, &set_of(&ayu())).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("null"), "unset roles are left out");
        let back = crate::theme::parse_set(&text).unwrap();
        assert_eq!(back.themes.len(), 2);
        assert_eq!(back.themes[0].name, "Ayu Light");
        assert_eq!(back.themes[0].colors.background.as_deref(), Some("#fafafa"));
        remove(&path).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn roles_are_read_and_written_by_key() {
        let mut t = (*theme("X", false)).clone();
        set_colors(&mut t, [("sidebar.background", Some("#123456".to_owned())), ("no.such.role", Some("#000000".into()))]);
        assert_eq!(color(&t, "sidebar.background").as_deref(), Some("#123456"));
        assert_eq!(color(&t, "background").as_deref(), Some("#fafafa"));
        set_colors(&mut t, [("background", None)]);
        assert_eq!(color(&t, "background"), None);
    }

    #[test]
    fn kit_files_import_renamed_on_clash_and_vscode_files_convert() {
        let kit = r##"{ "name": "Ayu", "themes": [
            { "name": "Ayu Light", "mode": "light", "colors": { "background": "#fafafa" } },
            { "name": "Ayu Dark", "mode": "dark", "colors": { "background": "#0b0e14" }, },
        ] }"##;
        let (set, kind) = import(kit, &|n| n.starts_with("Ayu ") && !n.starts_with("Ayu 2")).unwrap();
        assert_eq!(kind, ImportKind::Kit);
        assert_eq!(set.name, "Ayu 2");
        assert_eq!(set.themes.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(), ["Ayu 2 Light", "Ayu 2 Dark"]);
        let fresh = import(kit, &|_| false).unwrap().0;
        assert_eq!(fresh.themes[0].name, "Ayu Light", "no clash, no rename");

        let vscode = r##"{ "name": "Quiet Harbor", "type": "light", "colors": { "editor.background": "#f7f7f2", "button.background": "#336699" } }"##;
        let (set, kind) = import(vscode, &|_| false).unwrap();
        assert_eq!(kind, ImportKind::VsCode);
        assert_eq!(set.themes.len(), 1);
        assert!(!set.themes[0].mode.is_dark());
        assert_eq!(set.themes[0].colors.primary.as_deref(), Some("#336699"));

        assert!(import("not json", &|_| false).is_err());
        assert!(import(r#"{"hello": 1}"#, &|_| false).is_err());
        assert!(import(r#"{"themes": []}"#, &|_| false).is_err());
    }

    #[test]
    fn an_imported_vscode_theme_colours_code_with_its_tokens() {
        let text = r##"{ "name": "tokens", "type": "dark",
            "colors": { "editor.background": "#101820" },
            "tokenColors": [ { "scope": "keyword", "settings": { "foreground": "#81a1c1", "fontStyle": "italic" } } ] }"##;
        let (set, _) = import(text, &|_| false).unwrap();
        let value = sonic_rs::to_value(&set.themes[0]).unwrap();
        let keyword = &value["highlight"]["syntax"]["keyword"];
        assert!(keyword["color"].as_str().unwrap().to_lowercase().starts_with("#81a1c1"), "{keyword:?}");
        assert_eq!(keyword["font_style"].as_str(), Some("italic"));
    }
}
