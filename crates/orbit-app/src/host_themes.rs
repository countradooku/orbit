//! Themes the shown host publishes (`orbit_proto::theme`): a custom theme
//! the host's settings name, which this computer may not have, and its
//! background image.
//!
//! On each connection (and when the host says its list changed) the window
//! reads the list, fetches what it hasn't cached, and keeps it in
//! `<data folder>/host-themes/` by digest (`<digest>.json`, and
//! `<digest>.<png|jpg|…>` for the background), so a theme comes over the
//! wire once. [`crate::theme`] finds the host's themes after its bundled,
//! plugins' and this computer's own ones, and [`background`] says which
//! image the theme in use shows behind the window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::ThemeConfig;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::theme::CustomFile;

/// The cache folder in the data folder.
const DIR: &str = "host-themes";

#[derive(Default)]
struct HostThemes {
    dir: PathBuf,
    files: Rc<Vec<CustomFile>>,
    /// Theme name → its background image.
    backgrounds: HashMap<SharedString, PathBuf>,
    /// Bumped by every [`sync`]; an older one that finishes late is
    /// dropped.
    generation: u64,
}

impl Global for HostThemes {}

pub fn init(data_dir: &Path, cx: &mut App) {
    cx.set_global(HostThemes { dir: data_dir.join(DIR), ..HostThemes::default() });
}

/// The shown host's themes, by file.
pub fn files(cx: &App) -> Rc<Vec<CustomFile>> {
    cx.try_global::<HostThemes>().map(|h| h.files.clone()).unwrap_or_default()
}

/// One of the shown host's themes by name.
pub fn find(name: &str, cx: &App) -> Option<Rc<ThemeConfig>> {
    let host = cx.try_global::<HostThemes>()?;
    host.files.iter().flat_map(|f| f.themes.iter()).find(|t| t.name.as_ref() == name).cloned()
}

/// The background image the host published with the theme `name`.
pub fn background(name: &str, cx: &App) -> Option<PathBuf> {
    cx.try_global::<HostThemes>()?.backgrounds.get(name).cloned()
}

/// Where a published theme is cached: its file, and its background when
/// it has one.
fn cached(dir: &Path, theme: &PublishedTheme) -> (PathBuf, Option<PathBuf>) {
    let file = dir.join(format!("{}.json", theme.digest));
    let background = (!theme.background.is_empty()).then(|| file.with_extension(&theme.background));
    (file, background)
}

/// Whether a theme is cached whole.
fn is_cached(dir: &Path, theme: &PublishedTheme) -> bool {
    let (file, background) = cached(dir, theme);
    file.is_file() && background.is_none_or(|b| b.is_file())
}

/// Writes what the host sent to the cache.
fn store(dir: &Path, theme: &PublishedTheme, file: &str, background: Option<&ThemeBackground>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let (path, background_path) = cached(dir, theme);
    if let (Some(path), Some(b)) = (background_path, background) {
        if !background_ok(&b.ext, &b.bytes) {
            return Err(std::io::Error::other("the background isn't the image it says"));
        }
        std::fs::write(path, &b.bytes)?;
    }
    std::fs::write(path, file)
}

/// The cached themes of `list`: their files, and each theme's background.
/// Names a bundled or plugin theme, or this computer's own, already use
/// are left out (`taken`).
fn load(dir: &Path, list: &[PublishedTheme], taken: &dyn Fn(&str) -> bool) -> (Vec<CustomFile>, HashMap<SharedString, PathBuf>) {
    let mut files = Vec::new();
    let mut backgrounds = HashMap::new();
    for theme in list.iter().filter(|t| is_cached(dir, t)) {
        let (path, background) = cached(dir, theme);
        let Ok(set) = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| crate::theme::parse_set(&t)) else {
            continue;
        };
        let themes: Vec<Rc<ThemeConfig>> = set.themes.into_iter().filter(|t| !t.name.trim().is_empty() && !taken(&t.name)).map(Rc::new).collect();
        if themes.is_empty() {
            continue;
        }
        if let Some(background) = &background {
            for t in &themes {
                backgrounds.insert(t.name.clone(), background.clone());
            }
        }
        files.push(CustomFile { path, name: theme.name.clone().into(), themes });
    }
    (files, backgrounds)
}

/// Reads the shown host's published themes (`list`, or asks for it),
/// fetches the ones not cached, and shows them.
pub fn sync(app: &mut AppState, list: Option<Vec<PublishedTheme>>, cx: &mut Context<AppState>) {
    let Some(host) = cx.try_global::<HostThemes>() else { return };
    let dir = host.dir.clone();
    let generation = host.generation + 1;
    cx.global_mut::<HostThemes>().generation = generation;
    let asked = list.is_none().then(|| app.call(Command::Theme(ThemeCommand::List), cx));
    cx.spawn(async move |this, cx| {
        let list = match (list, asked) {
            (Some(list), _) => list,
            (None, Some(task)) => match task.await {
                Ok(Reply::Theme(reply)) => match *reply {
                    ThemeReply::List(list) => list,
                    ThemeReply::Theme { .. } => Vec::new(),
                },
                // An older host without published themes.
                _ => Vec::new(),
            },
            (None, None) => Vec::new(),
        };
        for theme in list.iter().filter(|t| !is_cached(&dir, t)) {
            let Ok(task) = this.update(cx, |app, cx| app.call(Command::Theme(ThemeCommand::Get { name: theme.name.clone() }), cx)) else {
                return;
            };
            if let Ok(Reply::Theme(reply)) = task.await
                && let ThemeReply::Theme { theme: got, file, background } = *reply
                && let Err(err) = store(&dir, &got, &file, background.as_ref())
            {
                log::warn!("couldn’t keep the host’s theme {}: {err}", got.name);
            }
        }
        cx.update(|cx| {
            if cx.try_global::<HostThemes>().is_none_or(|h| h.generation != generation) {
                return;
            }
            let taken = |name: &str| crate::theme::taken_locally(name, cx);
            let (files, backgrounds) = load(&dir, &list, &taken);
            let host = cx.global_mut::<HostThemes>();
            host.files = Rc::new(files);
            host.backgrounds = backgrounds;
            crate::settings::reapply_theme(cx);
            cx.refresh_windows();
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use orbit_proto::{PublishedTheme, ThemeBackground};

    use super::{is_cached, load, store};

    const SET: &str = r#"{"name": "Harbor", "themes": [{"name": "Harbor Light", "mode": "light", "colors": {}}, {"name": "Harbor Dark", "mode": "dark", "colors": {}}]}"#;

    fn published(background: &str) -> PublishedTheme {
        PublishedTheme {
            name: "Harbor".into(),
            themes: vec!["Harbor Light".into(), "Harbor Dark".into()],
            background: background.into(),
            digest: format!("d{background}"),
            bytes: 0,
        }
    }

    #[test]
    fn fetched_themes_are_cached_by_digest_with_their_background() {
        let dir = tempfile::tempdir().unwrap();
        let theme = published("png");
        assert!(!is_cached(dir.path(), &theme));
        let png = ThemeBackground { ext: "png".into(), bytes: b"\x89PNG\r\n\x1a\nimage".to_vec() };
        store(dir.path(), &theme, SET, Some(&png)).unwrap();
        assert!(is_cached(dir.path(), &theme));
        let (files, backgrounds) = load(dir.path(), std::slice::from_ref(&theme), &|_| false);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].themes.len(), 2);
        assert_eq!(backgrounds.get("Harbor Dark"), Some(&dir.path().join("dpng.png")));
        // A name taken here is left out; a background that isn't the image
        // it claims is never written.
        let (files, _) = load(dir.path(), &[theme], &|name| name == "Harbor Light");
        assert_eq!(files[0].themes.iter().map(|t| t.name.to_string()).collect::<Vec<_>>(), vec!["Harbor Dark"]);
        let gif = ThemeBackground { ext: "png".into(), bytes: b"GIF89a".to_vec() };
        assert!(store(dir.path(), &published("jpg"), SET, Some(&gif)).is_err());
        // Without a background, nothing else is needed.
        let plain = published("");
        store(dir.path(), &plain, SET, None).unwrap();
        assert!(is_cached(dir.path(), &plain));
    }
}
