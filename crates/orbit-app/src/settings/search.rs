//! Settings search: one index of every page, section and row, built from
//! the pages themselves, so nothing is listed by hand and a row can't be
//! missing from it. The settings page and the command palette both read it.
//!
//! A query matches word by word over a place's title, its page, its
//! section and its keywords. Results rank by how the title matches: the
//! whole title, then its start, then anywhere in it, then every word found
//! somewhere; within a rank, pages come before sections before rows, and
//! otherwise the order of the pages.

use gpui_kit::SharedString;

use super::kit::SettingPage;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Page,
    Section,
    Row,
}

/// A place in Settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub kind: Kind,
    pub title: SharedString,
    pub page: SharedString,
    pub section: Option<SharedString>,
    pub keywords: Vec<SharedString>,
    pub description: Option<SharedString>,
    /// Where opening it goes: a page, section or row id ([`row_id`]).
    pub target: SharedString,
    /// The row is in its section's Advanced area, which opening it unfolds.
    pub advanced: bool,
}

impl Entry {
    /// "Appearance › Text": where it is, for a result list.
    pub fn place(&self) -> String {
        match (&self.kind, &self.section) {
            (Kind::Page, _) => "Settings".to_owned(),
            (Kind::Section, _) | (Kind::Row, None) => format!("Settings › {}", self.page),
            (Kind::Row, Some(section)) => format!("Settings › {} › {section}", self.page),
        }
    }
}

/// A section's key on its page: its title, or its position when it has
/// none.
pub fn section_key(title: Option<&SharedString>, ix: usize) -> String {
    match title {
        Some(title) => title.to_string(),
        None => format!("§{ix}"),
    }
}

/// A row's key in its section: its title, or its position.
pub fn item_key(title: Option<&SharedString>, ix: usize) -> String {
    match title {
        Some(title) => title.to_string(),
        None => format!("#{ix}"),
    }
}

pub fn section_id(page: &str, section: &str) -> SharedString {
    format!("{page}/{section}").into()
}

pub fn row_id(page: &str, section: &str, row: &str) -> SharedString {
    format!("{page}/{section}/{row}").into()
}

/// The page an id ([`row_id`], [`section_id`] or a page title) is on.
pub fn page_of(id: &str) -> &str {
    id.split('/').next().unwrap_or(id)
}

/// The section id an id is in, if it names a section or row.
pub fn section_of(id: &str) -> Option<SharedString> {
    let mut parts = id.splitn(3, '/');
    let (page, section) = (parts.next()?, parts.next()?);
    Some(section_id(page, section))
}

/// Every place on `pages`, in page order.
pub fn index<'a>(pages: impl IntoIterator<Item = &'a SettingPage>) -> Vec<Entry> {
    let mut out = Vec::new();
    for page in pages {
        let p = page.title.clone();
        out.push(Entry {
            kind: Kind::Page,
            title: p.clone(),
            page: p.clone(),
            section: None,
            keywords: Vec::new(),
            description: page.description.clone(),
            target: p.clone(),
            advanced: false,
        });
        for (gx, group) in page.groups.iter().enumerate() {
            let skey = section_key(group.title.as_ref(), gx);
            // Rows drawn whole have no title of their own: their keywords
            // find the section.
            let untitled: Vec<SharedString> =
                group.items.iter().filter(|i| i.title.is_none()).flat_map(|i| i.keywords.iter().cloned()).collect();
            if let Some(title) = &group.title {
                out.push(Entry {
                    kind: Kind::Section,
                    title: title.clone(),
                    page: p.clone(),
                    section: Some(title.clone()),
                    keywords: untitled,
                    description: group.description.clone(),
                    target: section_id(&p, &skey),
                    advanced: false,
                });
            } else if !untitled.is_empty() {
                // An untitled section of one drawn row: the page stands for it.
                out.push(Entry {
                    kind: Kind::Section,
                    title: p.clone(),
                    page: p.clone(),
                    section: None,
                    keywords: untitled,
                    description: group.description.clone(),
                    target: section_id(&p, &skey),
                    advanced: false,
                });
            }
            for (ix, item) in group.items.iter().enumerate() {
                let Some(title) = &item.title else { continue };
                out.push(Entry {
                    kind: Kind::Row,
                    title: title.clone(),
                    page: p.clone(),
                    section: group.title.clone(),
                    keywords: item.keywords.clone(),
                    description: item.description.clone(),
                    target: row_id(&p, &skey, &item_key(Some(title), ix)),
                    advanced: item.advanced,
                });
            }
        }
    }
    out
}

/// How well an entry matches: lower is better; `None` when it doesn't.
pub fn score(query: &str, entry: &Entry) -> Option<u8> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return None;
    }
    let title = entry.title.to_lowercase();
    if title == query {
        return Some(0);
    }
    if title.starts_with(&query) {
        return Some(1);
    }
    if title.contains(&query) {
        return Some(2);
    }
    let mut haystack = format!("{title} {}", entry.page.to_lowercase());
    if let Some(section) = &entry.section {
        haystack.push(' ');
        haystack.push_str(&section.to_lowercase());
    }
    for keyword in &entry.keywords {
        haystack.push(' ');
        haystack.push_str(&keyword.to_lowercase());
    }
    query.split_whitespace().all(|word| haystack.contains(word)).then_some(3)
}

/// The entries matching `query`, best first.
pub fn search<'a>(query: &str, entries: &'a [Entry]) -> Vec<&'a Entry> {
    let mut found: Vec<(u8, Kind, usize, &Entry)> =
        entries.iter().enumerate().filter_map(|(ix, e)| score(query, e).map(|s| (s, e.kind, ix, e))).collect();
    found.sort_by_key(|(score, kind, ix, _)| (*score, *kind, *ix));
    found.into_iter().map(|(.., e)| e).collect()
}

#[cfg(test)]
mod tests {
    use super::super::kit::{SettingField, SettingGroup, SettingItem, SettingPage};
    use super::*;

    fn pages() -> Vec<SettingPage> {
        let switch = || SettingField::switch(|_| false, |_, _| {});
        vec![
            SettingPage::new("Appearance").groups([
                SettingGroup::new().title("Theme").item(SettingItem::new("Theme", switch()).keywords(["dark", "color"])),
                SettingGroup::new().title("Text").items([
                    SettingItem::new("Interface size", switch()).keywords(["zoom"]),
                    SettingItem::new("Code font", switch()).keywords(["monospace"]).advanced(),
                ]),
            ]),
            SettingPage::new("Diffs").group(
                SettingGroup::new()
                    .title("Review")
                    .items([SettingItem::new("Wrap long lines", switch()), SettingItem::new("Size of the diff font", switch())]),
            ),
            SettingPage::new("Voice").group(
                SettingGroup::new().title("Model").item(SettingItem::render(|_, _, _| gpui_kit::div()).keywords(["whisper"])),
            ),
        ]
    }

    fn titles(query: &str) -> Vec<String> {
        let index = index(&pages());
        search(query, &index).into_iter().map(|e| format!("{:?} {}", e.kind, e.target)).collect()
    }

    #[test]
    fn every_page_section_and_titled_row_is_indexed() {
        let index = index(&pages());
        let targets: Vec<&str> = index.iter().map(|e| e.target.as_ref()).collect();
        assert_eq!(
            targets,
            [
                "Appearance",
                "Appearance/Theme",
                "Appearance/Theme/Theme",
                "Appearance/Text",
                "Appearance/Text/Interface size",
                "Appearance/Text/Code font",
                "Diffs",
                "Diffs/Review",
                "Diffs/Review/Wrap long lines",
                "Diffs/Review/Size of the diff font",
                "Voice",
                "Voice/Model",
            ]
        );
        assert!(index.iter().find(|e| e.title == "Code font").unwrap().advanced);
    }

    #[test]
    fn exact_title_then_prefix_then_substring_then_all_words() {
        // "size": a prefix of one title, inside another.
        assert_eq!(titles("size"), ["Row Diffs/Review/Size of the diff font", "Row Appearance/Text/Interface size"]);
        // The page and the section named exactly come before the row.
        assert_eq!(titles("theme")[..2], ["Section Appearance/Theme", "Row Appearance/Theme/Theme"]);
        // Words found across title, page and keywords.
        assert_eq!(titles("appearance zoom"), ["Row Appearance/Text/Interface size"]);
        assert_eq!(titles("diffs wrap"), ["Row Diffs/Review/Wrap long lines"]);
        // Keywords of a drawn row find its section.
        assert_eq!(titles("whisper"), ["Section Voice/Model"]);
        assert!(titles("nothing like this").is_empty());
        assert!(titles("   ").is_empty());
    }

    #[test]
    fn ids_name_their_page_and_section() {
        let id = row_id("Appearance", "Text", "Code font");
        assert_eq!(page_of(&id), "Appearance");
        assert_eq!(section_of(&id).as_deref(), Some("Appearance/Text"));
        assert_eq!(page_of("Diffs"), "Diffs");
        assert_eq!(section_of("Diffs"), None);
    }
}
