//! The colour roles of a GPUI Kit theme file, grouped into families for the
//! theme editor's Advanced mode.
//!
//! The roles are the keys GPUI Kit's theme file reads (`ThemeConfigColors`
//! serialized), so a role GPUI Kit adds shows up here without a list to
//! keep: a key no family claims lands in Other.

use std::sync::OnceLock;

use gpui_kit::component::ThemeConfigColors;
use sonic_rs::JsonContainerTrait as _;

/// A family of roles, in the order the editor lists them.
pub struct RoleFamily {
    pub name: &'static str,
    pub roles: Vec<&'static str>,
}

/// Which family a role's key belongs to, by its first segment.
fn family_of(key: &str) -> &'static str {
    let first = key.split('.').next().unwrap_or(key);
    match first {
        "background" | "foreground" | "border" | "ring" | "caret" | "selection" | "overlay" | "window" | "drag" | "drop_target" => "Page",
        "primary" | "accent" | "secondary" | "muted" | "link" => "Accent and text",
        "danger" | "success" | "warning" | "info" => "Status",
        "button" => "Buttons",
        "sidebar" | "title_bar" | "status_bar" | "tab" | "tab_bar" => "Sidebar and bars",
        "list" | "table" | "description_list" => "Lists and tables",
        "popover" | "group_box" | "accordion" | "input" | "scrollbar" | "slider" | "switch" | "progress" | "skeleton" => "Surfaces and controls",
        "chart" | "base" => "Charts and palette",
        _ => "Other",
    }
}

const ORDER: [&str; 9] =
    ["Page", "Accent and text", "Status", "Surfaces and controls", "Sidebar and bars", "Lists and tables", "Buttons", "Charts and palette", "Other"];

/// Every role GPUI Kit's theme file has.
pub fn all() -> &'static [&'static str] {
    static ROLES: OnceLock<Vec<&'static str>> = OnceLock::new();
    ROLES.get_or_init(|| {
        let value = sonic_rs::to_value(&ThemeConfigColors::default()).unwrap_or_default();
        let mut keys: Vec<&'static str> = value
            .as_object()
            .map(|o| o.iter().map(|(k, _)| &*Box::leak(k.to_owned().into_boxed_str())).collect())
            .unwrap_or_default();
        keys.sort_unstable();
        keys
    })
}

/// The roles by family, families in [`ORDER`], roles by name; only roles
/// `keep` lets through, and only families left with any.
pub fn families(keep: impl Fn(&str) -> bool) -> Vec<RoleFamily> {
    ORDER
        .iter()
        .map(|name| RoleFamily { name, roles: all().iter().copied().filter(|k| family_of(k) == *name && keep(k)).collect() })
        .filter(|f| !f.roles.is_empty())
        .collect()
}

/// A role as people read it: `sidebar.accent.foreground` → "Sidebar accent foreground".
pub fn label(key: &str) -> String {
    let words: Vec<String> = key.split(['.', '_']).map(str::to_owned).collect();
    let text = words.join(" ");
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Whether `query` finds the role: every word in its key, label or family.
pub fn matches(key: &str, query: &str) -> bool {
    let hay = format!("{key} {} {}", label(key), family_of(key)).to_lowercase();
    query.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_role_of_the_theme_file_is_listed_once() {
        let roles = all();
        for key in ["background", "foreground", "primary.background", "sidebar.accent.foreground", "base.blue", "chart.1"] {
            assert!(roles.contains(&key), "{key} is a role");
        }
        let listed: usize = families(|_| true).iter().map(|f| f.roles.len()).sum();
        assert_eq!(listed, roles.len(), "each role is in exactly one family");
    }

    #[test]
    fn the_filter_keeps_matching_roles_and_drops_empty_families() {
        let found = families(|k| matches(k, "sidebar fore"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Sidebar and bars");
        assert!(found[0].roles.contains(&"sidebar.foreground"));
        assert!(found[0].roles.iter().all(|r| r.contains("foreground")), "every word must match");
        let status = families(|k| matches(k, "status"));
        assert!(status.iter().any(|f| f.name == "Status" && f.roles.contains(&"danger.background")), "a family's name finds its roles");
    }

    #[test]
    fn labels_read_as_words() {
        assert_eq!(label("sidebar.accent.foreground"), "Sidebar accent foreground");
        assert_eq!(label("group_box.background"), "Group box background");
    }
}
