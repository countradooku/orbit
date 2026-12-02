//! Themes from Open VSX (open-vsx.org, the open registry of VS Code
//! extensions): Settings › Appearance › Theme › Open VSX… searches its
//! Themes category; Install downloads the extension, reads the color
//! themes it contributes (`contributes.themes` in its `package.json`,
//! following `include`), and imports each as a VS Code theme
//! (`super::custom::import`). Only the theme files are read: nothing in the
//! extension runs.

use std::io::Read as _;
use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogClose;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use sonic_rs::{JsonContainerTrait as _, JsonValueMutTrait as _, JsonValueTrait as _};

const API: &str = "https://open-vsx.org/api/-/search";
/// A theme extension larger than this isn't downloaded.
const MAX_VSIX: u64 = 64 * 1024 * 1024;

/// One extension a search found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
    pub namespace: String,
    pub name: String,
    pub display_name: String,
    pub description: String,
    pub version: String,
    pub downloads: u64,
    /// The `.vsix` file.
    pub download: String,
}

/// The search address for `query` in the Themes category, most downloaded
/// first.
pub fn search_url(query: &str) -> String {
    let encoded: String = query
        .trim()
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".to_owned(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("{API}?category=Themes&size=30&sortBy=downloadCount&sortOrder=desc&query={encoded}")
}

/// The extensions of a search answer.
pub fn parse_search(text: &str) -> Result<Vec<Extension>, String> {
    let value: sonic_rs::Value = sonic_rs::from_str(text).map_err(|_| "Open VSX answered something that isn’t JSON.".to_owned())?;
    let Some(list) = value.get("extensions").and_then(|e| e.as_array()) else {
        return Err("Open VSX answered without a list of extensions.".into());
    };
    let s = |v: &sonic_rs::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_owned();
    Ok(list
        .iter()
        .filter_map(|e| {
            let download = e.get("files").and_then(|f| f.get("download")).and_then(|d| d.as_str())?.to_owned();
            let name = s(e, "name");
            Some(Extension {
                namespace: s(e, "namespace"),
                display_name: Some(s(e, "displayName")).filter(|d| !d.is_empty()).unwrap_or_else(|| name.clone()),
                name,
                description: s(e, "description"),
                version: s(e, "version"),
                downloads: e.get("downloadCount").and_then(|d| d.as_u64()).unwrap_or(0),
                download,
            })
        })
        .collect())
}

/// Reads one file of the archive as text.
fn entry(archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, path: &str) -> Option<String> {
    let mut file = archive.by_name(path).ok()?;
    if file.size() > 8 * 1024 * 1024 {
        return None;
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    Some(text)
}

/// `extension/themes/../x.json` with `.` and `..` resolved.
fn join(base: &str, relative: &str) -> String {
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    parts.pop(); // the file's own name
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// A theme file with its `include` chain merged in (the included file's
/// colours and token rules first, the including file's over them).
fn resolved(archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, path: &str, depth: u8) -> Option<sonic_rs::Value> {
    let text = entry(archive, path)?;
    let mut value: sonic_rs::Value = sonic_rs::from_str(&crate::keymap::strip_jsonc(&text)).ok()?;
    let include = value.get("include").and_then(|i| i.as_str()).map(str::to_owned);
    if let (Some(include), true) = (include, depth < 4)
        && let Some(base) = resolved(archive, &join(path, &include), depth + 1)
    {
        let mut colors = base.get("colors").and_then(|c| c.as_object()).cloned().unwrap_or_default();
        if let Some(own) = value.get("colors").and_then(|c| c.as_object()) {
            for (k, v) in own.iter() {
                colors.insert(k, v.clone());
            }
        }
        let mut tokens = base.get("tokenColors").and_then(|t| t.as_array()).cloned().unwrap_or_default();
        if let Some(own) = value.get("tokenColors").and_then(|t| t.as_array()) {
            for rule in own.iter() {
                tokens.push(rule.clone());
            }
        }
        if let Some(object) = value.as_object_mut() {
            object.insert("colors", colors);
            object.insert("tokenColors", tokens);
            if object.get(&"type").is_none() && let Some(kind) = base.get("type") {
                object.insert("type", kind.clone());
            }
        }
    }
    Some(value)
}

/// The colour themes an extension contributes: each one's label and its
/// theme JSON (includes merged), from the `.vsix` bytes.
pub fn themes_in_vsix(bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| "The extension isn’t a readable archive.".to_owned())?;
    let manifest = entry(&mut archive, "extension/package.json").ok_or("The extension has no package.json.")?;
    let manifest: sonic_rs::Value = sonic_rs::from_str(&manifest).map_err(|_| "The extension’s package.json doesn’t read.".to_owned())?;
    let themes = manifest.get("contributes").and_then(|c| c.get("themes")).and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for theme in themes.iter() {
        let Some(path) = theme.get("path").and_then(|p| p.as_str()) else { continue };
        let label = theme.get("label").and_then(|l| l.as_str()).unwrap_or("").to_owned();
        let full = join("extension/package.json", path);
        let Some(mut value) = resolved(&mut archive, &full, 0) else { continue };
        // The label names the theme; `uiTheme` says light or dark.
        if let Some(object) = value.as_object_mut() {
            if !label.is_empty() {
                object.insert("name", label.as_str());
            }
            if object.get(&"type").is_none() {
                let dark = !matches!(theme.get("uiTheme").and_then(|u| u.as_str()), Some("vs" | "hc-light"));
                object.insert("type", if dark { "dark" } else { "light" });
            }
        }
        out.push((label, sonic_rs::to_string(&value).map_err(|e| e.to_string())?));
    }
    if out.is_empty() {
        return Err("That extension contributes no color theme.".into());
    }
    Ok(out)
}

// ── The dialog ───────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
enum Found {
    Idle,
    Searching,
    Results(Vec<Extension>),
    Failed(String),
}

struct Search {
    input: Entity<InputState>,
    found: Found,
    installing: Option<String>,
    _input: Subscription,
    _debounce: Option<Task<()>>,
}

impl Search {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search Open VSX themes: dracula, nord, catppuccin…"));
        let sub = cx.subscribe_in(&input, window, |this: &mut Self, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                // A pause after typing searches.
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(350)).await;
                    let _ = this.update(cx, |this, cx| this.search(cx));
                });
                this._debounce = Some(task);
            }
        });
        let mut search = Self { input, found: Found::Idle, installing: None, _input: sub, _debounce: None };
        search.search(cx);
        search
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let url = search_url(&self.input.read(cx).value());
        self.found = Found::Searching;
        cx.notify();
        let read = cx.background_executor().spawn(async move { crate::update::download::fetch_text(&url).and_then(|t| parse_search(&t)) });
        cx.spawn(async move |this, cx| {
            let found = read.await;
            let _ = this.update(cx, |this, cx| {
                this.found = match found {
                    Ok(list) => Found::Results(list),
                    Err(e) => Found::Failed(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn install(&mut self, extension: Extension, window: &mut Window, cx: &mut Context<Self>) {
        self.installing = Some(extension.download.clone());
        cx.notify();
        let dir = std::env::temp_dir().join(format!("orbit-openvsx-{}", std::process::id()));
        let work = cx.background_executor().spawn(async move {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let vsix = dir.join(format!("{}.{}.vsix", extension.namespace, extension.name));
            let progress = crate::update::download::Progress::new();
            crate::update::download::download(&extension.download, &vsix, None, &progress)?;
            if std::fs::metadata(&vsix).map(|m| m.len()).unwrap_or(0) > MAX_VSIX {
                return Err("That extension is too large to be a theme.".to_owned());
            }
            let bytes = std::fs::read(&vsix).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(&vsix);
            let mut paths: Vec<PathBuf> = Vec::new();
            for (ix, (_, json)) in themes_in_vsix(&bytes)?.into_iter().enumerate() {
                let path = dir.join(format!("{}-{ix}.json", extension.name));
                std::fs::write(&path, json).map_err(|e| e.to_string())?;
                paths.push(path);
            }
            Ok::<_, String>(paths)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.installing = None;
                match result {
                    Ok(paths) => {
                        super::import_paths(&paths, window, cx);
                        for path in &paths {
                            let _ = std::fs::remove_file(path);
                        }
                    }
                    Err(e) => window.push_notification(gpui_kit::component::notification::Notification::error(e), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Search {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body: AnyElement = match &self.found {
            Found::Idle | Found::Searching => div().p_3().text_sm().text_color(theme.muted_foreground).child("Searching…").into_any_element(),
            Found::Failed(e) => div().p_3().text_sm().text_color(theme.danger).child(format!("Couldn’t search Open VSX: {e}")).into_any_element(),
            Found::Results(list) if list.is_empty() => div().p_3().text_sm().text_color(theme.muted_foreground).child("No theme matches.").into_any_element(),
            Found::Results(list) => v_flex()
                .children(list.iter().map(|ext| {
                    let busy = self.installing.as_deref() == Some(ext.download.as_str());
                    let any_busy = self.installing.is_some();
                    let picked = ext.clone();
                    h_flex()
                        .id(SharedString::from(format!("openvsx-{}-{}", ext.namespace, ext.name)))
                        .gap_3()
                        .px_2()
                        .py_1p5()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().truncate().child(format!("{} {}", ext.display_name, ext.version)))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(format!("{} · {} downloads · {}", ext.namespace, ext.downloads, ext.description)),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("openvsx-install-{}-{}", ext.namespace, ext.name)))
                                .outline()
                                .small()
                                .label("Install")
                                .loading(busy)
                                .disabled(any_busy && !busy)
                                .on_click(cx.listener(move |this, _, window, cx| this.install(picked.clone(), window, cx))),
                        )
                }))
                .into_any_element(),
        };
        v_flex()
            .gap_2()
            .child(Input::new(&self.input).small().prefix(gpui_kit::component::Icon::new(IconName::Search).xsmall()))
            .child(div().id("openvsx-results").h(px(380.)).overflow_y_scroll().border_1().border_color(theme.border).rounded(theme.radius).child(body))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Install reads only the color themes in an extension; nothing in it runs."),
            )
    }
}

/// Opens the Open VSX search.
pub fn open(window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| Search::new(window, cx));
    let focus = view.read(cx).input.read(cx).focus_handle(cx);
    crate::ui::open_dialog(window, cx, move |dialog, _, _| {
        dialog
            .title("Themes from Open VSX")
            .w(px(600.))
            .child(view.clone())
            .footer(h_flex().w_full().justify_end().child(DialogClose::new().child(Button::new("openvsx-done").primary().small().label("Done"))))
    });
    window.focus(&focus, cx);
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::{join, parse_search, search_url, themes_in_vsix};

    #[test]
    fn searches_ask_for_themes_and_answers_are_read() {
        assert_eq!(
            search_url(" tokyo night&x "),
            "https://open-vsx.org/api/-/search?category=Themes&size=30&sortBy=downloadCount&sortOrder=desc&query=tokyo+night%26x"
        );
        let answer = r#"{"offset":0,"totalSize":1,"extensions":[
            {"namespace":"enkia","name":"tokyo-night","version":"1.0.6","displayName":"Tokyo Night","description":"A clean theme","downloadCount":1200,
             "files":{"download":"https://open-vsx.org/api/enkia/tokyo-night/1.0.6/file/enkia.tokyo-night-1.0.6.vsix"}},
            {"namespace":"x","name":"broken","version":"1"}]}"#;
        let found = parse_search(answer).unwrap();
        assert_eq!(found.len(), 1, "an extension without a download is left out");
        assert_eq!((found[0].display_name.as_str(), found[0].downloads), ("Tokyo Night", 1200));
        assert!(parse_search("{}").is_err());
    }

    #[test]
    fn an_extensions_themes_are_read_with_their_includes() {
        let mut bytes = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut bytes));
            let options = zip::write::SimpleFileOptions::default();
            let mut add = |path: &str, text: &str| {
                zip.start_file(path, options).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            };
            add(
                "extension/package.json",
                r#"{"name":"harbor","contributes":{"themes":[{"label":"Harbor Night","uiTheme":"vs-dark","path":"./themes/night.json"},{"label":"Harbor Day","uiTheme":"vs","path":"./themes/day.json"}]}}"#,
            );
            add("extension/themes/base.json", r##"{"colors":{"editor.background":"#101820","sideBar.background":"#0b1218"},"tokenColors":[{"scope":"comment","settings":{"foreground":"#5c6773"}}]}"##);
            add("extension/themes/night.json", r##"{ // comments are allowed
                "include":"./base.json","colors":{"editor.foreground":"#d8dee9"}}"##);
            add("extension/themes/day.json", r##"{"colors":{"editor.background":"#fafafa"}}"##);
            zip.finish().unwrap();
        }
        let themes = themes_in_vsix(&bytes).unwrap();
        assert_eq!(themes.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["Harbor Night", "Harbor Day"]);
        let night: sonic_rs::Value = sonic_rs::from_str(&themes[0].1).unwrap();
        use sonic_rs::JsonValueTrait as _;
        assert_eq!(night["colors"]["editor.background"].as_str(), Some("#101820"), "from the include");
        assert_eq!(night["colors"]["editor.foreground"].as_str(), Some("#d8dee9"));
        assert_eq!(night["tokenColors"][0]["scope"].as_str(), Some("comment"));
        assert_eq!(night["type"].as_str(), Some("dark"));
        let day: sonic_rs::Value = sonic_rs::from_str(&themes[1].1).unwrap();
        assert_eq!(day["type"].as_str(), Some("light"));
        // Each imports as a VS Code theme.
        let (set, _) = super::super::custom::import(&themes[0].1, &|_| false).unwrap();
        assert_eq!(set.name.as_ref(), "Harbor Night");
        assert_eq!(join("extension/themes/night.json", "../x/./y.json"), "extension/x/y.json");
    }
}
