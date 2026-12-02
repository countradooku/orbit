//! Themes this host publishes to its clients ([`ThemeCommand`]; see
//! `orbit_proto::theme`): kept in `<data>/published-themes/` as
//! `<stem>.json` with an optional background image `<stem>.<ext>` beside
//! it. A client that lacks a theme the host's settings name fetches it
//! from here, background included.

use std::path::{Path, PathBuf};

use orbit_proto::*;
use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};

use super::orchestrator::{CommandResult, Orchestrator};

/// The folder in the host's data folder.
pub(crate) const DIR: &str = "published-themes";

/// What a theme file says about itself: its family's name and its themes'
/// names. Refuses what isn't a theme set.
pub(crate) fn read_set(text: &str) -> Result<(String, Vec<String>), String> {
    let value: sonic_rs::Value = sonic_rs::from_str(text).map_err(|e| format!("The theme file isn't JSON: {e}"))?;
    let themes = value.get("themes").and_then(|t| t.as_array()).ok_or("A theme file has a \"themes\" list.")?;
    let mut names = Vec::new();
    for theme in themes.iter() {
        let name = theme.get("name").and_then(|n| n.as_str()).map(str::trim).unwrap_or_default();
        if name.is_empty() {
            return Err("Each theme in the file needs a name.".into());
        }
        match theme.get("mode").and_then(|m| m.as_str()) {
            Some("light" | "dark") => {}
            _ => return Err(format!("Theme “{name}” needs \"mode\": \"light\" or \"dark\".")),
        }
        if names.iter().any(|n: &String| n == name) {
            return Err(format!("The file names “{name}” twice."));
        }
        names.push(name.to_owned());
    }
    let first = names.first().cloned().ok_or("The theme file has no themes.")?;
    let family = value.get("name").and_then(|n| n.as_str()).map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned).unwrap_or(first);
    Ok((family, names))
}

/// The published themes in `dir`, by name.
pub(crate) fn list(dir: &Path) -> Vec<PublishedTheme> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PublishedTheme> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| describe(&p).ok().map(|(theme, _, _)| theme))
        .collect();
    out.sort_by_key(|t| t.name.to_lowercase());
    out
}

/// The background image beside `file`, if there is one: its type and
/// path.
fn background_of(file: &Path) -> Option<(String, PathBuf)> {
    BACKGROUND_EXTENSIONS.iter().map(|ext| (ext.to_string(), file.with_extension(ext))).find(|(_, p)| p.is_file())
}

/// A published theme file: what it is, its text and its background.
fn describe(file: &Path) -> Result<(PublishedTheme, String, Option<ThemeBackground>), String> {
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let (name, themes) = read_set(&text)?;
    let background = match background_of(file) {
        Some((ext, path)) => Some(ThemeBackground { bytes: std::fs::read(path).map_err(|e| e.to_string())?, ext }),
        None => None,
    };
    let mut hasher = blake3::Hasher::new();
    hasher.update(text.as_bytes());
    if let Some(b) = &background {
        hasher.update(b.ext.as_bytes());
        hasher.update(&b.bytes);
    }
    let theme = PublishedTheme {
        name,
        themes,
        background: background.as_ref().map(|b| b.ext.clone()).unwrap_or_default(),
        digest: hasher.finalize().to_hex().to_string(),
        bytes: (text.len() + background.as_ref().map_or(0, |b| b.bytes.len())) as u64,
    };
    Ok((theme, text, background))
}

/// The file of the published theme called `name` (its family's name, or
/// one of its themes').
fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    let name = name.trim();
    let entries = std::fs::read_dir(dir).ok()?;
    entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).find(|p| {
        describe(p).is_ok_and(|(t, _, _)| t.name.eq_ignore_ascii_case(name) || t.themes.iter().any(|n| n == name))
    })
}

/// Publishes `file` (and `background`) in `dir`, replacing what was
/// published under the same family name.
pub(crate) fn publish(dir: &Path, file: &str, background: Option<ThemeBackground>) -> Result<(), String> {
    if file.len() > MAX_THEME_FILE {
        return Err(format!("The theme file is larger than {} KB.", MAX_THEME_FILE / 1024));
    }
    let (name, themes) = read_set(file)?;
    let stem = theme_file_stem(&name);
    if stem.is_empty() {
        return Err(format!("“{name}” needs a letter or digit to be published."));
    }
    if let Some(b) = &background {
        if !BACKGROUND_EXTENSIONS.contains(&b.ext.as_str()) {
            return Err("The background is a WebP, PNG or JPEG image.".into());
        }
        if b.bytes.len() > MAX_THEME_BACKGROUND {
            return Err(format!("The background image is larger than {} MB.", MAX_THEME_BACKGROUND / (1024 * 1024)));
        }
        if !orbit_proto::background_ok(&b.ext, &b.bytes) {
            return Err(format!("The background isn't a {} image.", b.ext.to_uppercase()));
        }
    }
    let published = list(dir);
    // Another family may not take these themes' names.
    if let Some(clash) = published.iter().filter(|p| theme_file_stem(&p.name) != stem).find(|p| p.themes.iter().any(|t| themes.contains(t))) {
        return Err(format!("“{}” already publishes a theme of the same name; remove it first.", clash.name));
    }
    if published.len() >= MAX_PUBLISHED_THEMES && !published.iter().any(|p| theme_file_stem(&p.name) == stem) {
        return Err(format!("This host already publishes {MAX_PUBLISHED_THEMES} themes; remove one first."));
    }
    crate::private_fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{stem}.json"));
    for ext in BACKGROUND_EXTENSIONS {
        let _ = std::fs::remove_file(path.with_extension(ext));
    }
    if let Some(b) = background {
        crate::private_fs::write(&path.with_extension(&b.ext), &b.bytes).map_err(|e| e.to_string())?;
    }
    crate::private_fs::write(&path, file.as_bytes()).map_err(|e| e.to_string())
}

/// Stops publishing `name`.
pub(crate) fn remove(dir: &Path, name: &str) -> Result<(), String> {
    let path = find(dir, name).ok_or_else(|| format!("No published theme is called “{}”.", name.trim()))?;
    for ext in BACKGROUND_EXTENSIONS {
        let _ = std::fs::remove_file(path.with_extension(ext));
    }
    std::fs::remove_file(&path).map_err(|e| e.to_string())
}

impl Orchestrator {
    fn themes_dir(&self) -> PathBuf {
        self.store.dir().join(DIR)
    }

    /// `Command::Theme`.
    pub(crate) fn theme_command(&mut self, command: ThemeCommand) -> CommandResult {
        let dir = self.themes_dir();
        let changed = match command {
            ThemeCommand::List => return Ok(Reply::Theme(Box::new(ThemeReply::List(list(&dir))))),
            ThemeCommand::Get { name } => {
                let path = find(&dir, &name).ok_or_else(|| format!("This host doesn't publish “{}”.", name.trim()))?;
                let (theme, file, background) = describe(&path)?;
                return Ok(Reply::Theme(Box::new(ThemeReply::Theme { theme, file, background })));
            }
            ThemeCommand::Publish { file, background } => publish(&dir, &file, background),
            ThemeCommand::Remove { name } => remove(&dir, &name),
        };
        changed?;
        let published = list(&dir);
        self.emit(Event::ThemesPublished(published.clone()));
        Ok(Reply::Theme(Box::new(ThemeReply::List(published))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SET: &str = r#"{"name": "Harbor", "themes": [
        {"name": "Harbor Light", "mode": "light", "colors": {}},
        {"name": "Harbor Dark", "mode": "dark", "colors": {}}
    ]}"#;

    fn png() -> ThemeBackground {
        ThemeBackground { ext: "png".into(), bytes: b"\x89PNG\r\n\x1a\nfake".to_vec() }
    }

    #[test]
    fn a_theme_is_published_with_its_background_found_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join(DIR);
        publish(&dir, SET, Some(png())).unwrap();
        let list = list(&dir);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].name.as_str(), list[0].themes.len(), list[0].background.as_str()), ("Harbor", 2, "png"));
        assert!(dir.join("harbor.json").is_file() && dir.join("harbor.png").is_file());
        // Found by the family or a theme's name.
        let (theme, file, background) = describe(&find(&dir, "Harbor Dark").unwrap()).unwrap();
        assert_eq!((theme.digest.clone(), file.as_str()), (list[0].digest.clone(), SET));
        assert_eq!(background.unwrap(), png());
        // Republishing without a background drops the old one and changes
        // the digest.
        publish(&dir, SET, None).unwrap();
        assert!(!dir.join("harbor.png").exists());
        assert_ne!(super::list(&dir)[0].digest, theme.digest);
        remove(&dir, "harbor").unwrap();
        assert!(super::list(&dir).is_empty());
        assert!(remove(&dir, "harbor").is_err());
    }

    #[test]
    fn what_isnt_a_theme_set_or_an_image_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(publish(dir.path(), "not json", None).unwrap_err().contains("isn't JSON"));
        assert!(publish(dir.path(), r#"{"themes": []}"#, None).unwrap_err().contains("no themes"));
        assert!(publish(dir.path(), r#"{"themes": [{"name": "X"}]}"#, None).unwrap_err().contains("mode"));
        let gif = ThemeBackground { ext: "png".into(), bytes: b"GIF89a".to_vec() };
        assert!(publish(dir.path(), SET, Some(gif)).unwrap_err().contains("isn't a PNG"));
        let svg = ThemeBackground { ext: "svg".into(), bytes: b"<svg/>".to_vec() };
        assert!(publish(dir.path(), SET, Some(svg)).unwrap_err().contains("WebP, PNG or JPEG"));
        // Another family can't take a published theme's name.
        publish(dir.path(), SET, None).unwrap();
        let other = r#"{"name": "Other", "themes": [{"name": "Harbor Dark", "mode": "dark"}]}"#;
        assert!(publish(dir.path(), other, None).unwrap_err().contains("same name"));
    }
}
