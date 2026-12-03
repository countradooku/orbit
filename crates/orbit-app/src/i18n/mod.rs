//! The interface language: a key table, English as the source, and the
//! "System" choice.
//!
//! Strings go through [`t!`] by key (`t!("general.group.labs")`); [`fill`] puts
//! values into a string's `{name}` slots. Each language is a table of keys
//! to text ([`Locale`]); English ([`en::TABLE`]) is the source every key
//! must be in, and a key another language lacks falls back to it. Settings ›
//! General › Language picks one, or "System", which follows the
//! computer's language when Orbit has it and English otherwise. The choice
//! is this computer's (`ShellPrefs::language`), not the host's: it changes
//! only what this window draws, so no command or event carries it.
//!
//! Counted strings go through [`tn!`] (`tn!("sidebar.projects_shown", n)`):
//! the key names a group of forms, `key.one`, `key.other` and, for the
//! languages that have them, `key.few` and `key.many`; the language's
//! [`Plural`] rule picks one for the count, and `{count}` is filled in.
//!
//! Besides English, the languages T3 Code has ship as machine drafts
//! (German, Spanish, French, Japanese, Korean, Brazilian Portuguese,
//! Russian, Swedish, Chinese): [`Locale::draft`] marks them, and Settings
//! says so beside the choice until someone reviews them. Tests fail on a
//! key used in the code that the English table lacks, on a language that
//! lacks a key or a plural form, and on a translation whose `{slots}`
//! differ from English's.

pub mod de;
pub mod en;
pub mod es;
pub mod fr;
pub mod ja;
pub mod ko;
pub mod pt_br;
pub mod ru;
pub mod sv;
pub mod zh;

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// How a language picks the form of a counted string (CLDR's cardinal
/// rules, for whole numbers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plural {
    /// One for 1, other for the rest (English, German, Spanish, Swedish).
    OneOther,
    /// One for 0 and 1, other for the rest (French, Brazilian Portuguese).
    ZeroOneOther,
    /// A single form (Japanese, Korean, Chinese).
    Other,
    /// One, few and many by the last digits (Russian).
    Slavic,
}

impl Plural {
    /// The forms a table in this language must have for each counted key.
    #[cfg(test)]
    pub fn forms(self) -> &'static [&'static str] {
        match self {
            Plural::OneOther | Plural::ZeroOneOther => &["one", "other"],
            Plural::Other => &["other"],
            Plural::Slavic => &["one", "few", "many", "other"],
        }
    }

    /// The form for `n`.
    pub fn form(self, n: u64) -> &'static str {
        match self {
            Plural::OneOther if n == 1 => "one",
            Plural::ZeroOneOther if n <= 1 => "one",
            Plural::Slavic => match (n % 10, n % 100) {
                (1, h) if h != 11 => "one",
                (2..=4, h) if !(12..=14).contains(&h) => "few",
                _ => "many",
            },
            _ => "other",
        }
    }
}

/// One interface language.
pub struct Locale {
    /// BCP 47 (`en`, `pt-BR`).
    pub code: &'static str,
    /// Its name in itself ("English", "Deutsch").
    pub name: &'static str,
    pub table: &'static [(&'static str, &'static str)],
    pub plural: Plural,
    /// Machine-drafted and not yet reviewed by someone who speaks it:
    /// Settings says so beside the choice.
    pub draft: bool,
}

const fn draft(code: &'static str, name: &'static str, table: &'static [(&'static str, &'static str)], plural: Plural) -> Locale {
    Locale { code, name, table, plural, draft: true }
}

/// The languages Orbit has, English first.
pub const LOCALES: &[Locale] = &[
    Locale { code: "en", name: "English", table: en::TABLE, plural: Plural::OneOther, draft: false },
    draft("de", "Deutsch", de::TABLE, Plural::OneOther),
    draft("es", "Español", es::TABLE, Plural::OneOther),
    draft("fr", "Français", fr::TABLE, Plural::ZeroOneOther),
    draft("ja", "日本語", ja::TABLE, Plural::Other),
    draft("ko", "한국어", ko::TABLE, Plural::Other),
    draft("pt-BR", "Português (Brasil)", pt_br::TABLE, Plural::ZeroOneOther),
    draft("ru", "Русский", ru::TABLE, Plural::Slavic),
    draft("sv", "Svenska", sv::TABLE, Plural::OneOther),
    draft("zh", "中文（简体）", zh::TABLE, Plural::Other),
];

/// The language shown: an index into [`LOCALES`].
static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// Each language's table as a map, built on first use.
fn maps() -> &'static Vec<HashMap<&'static str, &'static str>> {
    static MAPS: OnceLock<Vec<HashMap<&'static str, &'static str>>> = OnceLock::new();
    MAPS.get_or_init(|| LOCALES.iter().map(|l| l.table.iter().copied().collect()).collect())
}

fn current_index() -> usize {
    CURRENT.load(Ordering::Relaxed).min(LOCALES.len() - 1)
}

/// "Draft translation…", in the language shown, while that language is a
/// machine draft nobody has reviewed; `None` for English or a reviewed one.
pub fn draft_note() -> Option<&'static str> {
    draft_note_in(current_index())
}

fn draft_note_in(index: usize) -> Option<&'static str> {
    LOCALES.get(index).filter(|l| l.draft).map(|_| text_in(index, "general.language.draft"))
}

/// The text for `key` in the language shown, else in English, else the
/// key itself (a test keeps that from happening).
pub fn text(key: &'static str) -> &'static str {
    text_in(current_index(), key)
}

/// [`text`] in the language at `index` in [`LOCALES`].
pub fn text_in(index: usize, key: &'static str) -> &'static str {
    lookup(index, key).unwrap_or(key)
}

/// `key` in the language at `index`, else in English.
fn lookup(index: usize, key: &str) -> Option<&'static str> {
    let maps = maps();
    pick(maps.get(index), &maps[0], key)
}

/// `key` in `own`, else in `english`.
fn pick(own: Option<&Map>, english: &Map, key: &str) -> Option<&'static str> {
    own.and_then(|m| m.get(key)).or_else(|| english.get(key)).copied()
}

type Map = HashMap<&'static str, &'static str>;

/// The form of the counted string `key` for `n` in the language shown,
/// with `{count}` filled in.
pub fn plural(key: &'static str, n: u64) -> String {
    plural_in(current_index(), key, n)
}

/// [`plural`] in the language at `index` in [`LOCALES`]. A form the
/// language lacks falls back to its `other`, then to English's form.
pub fn plural_in(index: usize, key: &'static str, n: u64) -> String {
    let maps = maps();
    let index = index.min(maps.len() - 1);
    let form = LOCALES[index].plural.form(n);
    let found = maps[index]
        .get(format!("{key}.{form}").as_str())
        .or_else(|| maps[index].get(format!("{key}.other").as_str()))
        .copied()
        .or_else(|| maps[0].get(format!("{key}.{}", LOCALES[0].plural.form(n)).as_str()).copied())
        .unwrap_or(key);
    fill(found, &[("count", &n.to_string())])
}

/// The string for a key: `t!("general.group.labs")`.
#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::i18n::text($key)
    };
}

/// The counted string for a key and a number, `{count}` filled in:
/// `tn!("sidebar.projects_shown", 3)`.
#[macro_export]
macro_rules! tn {
    ($key:literal, $n:expr) => {
        $crate::i18n::plural($key, ($n) as u64)
    };
}

/// `text` with each `{name}` replaced by its value.
pub fn fill(text: &str, values: &[(&str, &str)]) -> String {
    let mut out = text.to_owned();
    for (name, value) in values {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

/// The `{name}` slots in `text`, sorted.
#[cfg(test)]
pub fn slots(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('}') else { break };
        let name = &rest[..close];
        if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            found.push(name);
        }
        rest = &rest[close + 1..];
    }
    found.sort_unstable();
    found
}

/// The language for a setting (`""` is System) on a computer whose
/// language is `system` (`de_DE.UTF-8`, `pt-BR`, `en_GB`): the language
/// named, or the computer's when Orbit has it (by language and region, then
/// by language), else English.
pub fn resolve(setting: &str, system: &str) -> &'static Locale {
    let wanted = if setting.trim().is_empty() { system } else { setting };
    let tag = wanted.split(['.', '@']).next().unwrap_or_default().replace('_', "-").to_ascii_lowercase();
    let language = tag.split('-').next().unwrap_or_default().to_owned();
    // Orbit's Chinese is Simplified: a Traditional Chinese reader gets
    // English rather than a script they didn't pick.
    let traditional = language == "zh" && tag.split('-').skip(1).any(|p| matches!(p, "hant" | "tw" | "hk" | "mo"));
    LOCALES
        .iter()
        .find(|l| l.code.to_ascii_lowercase() == tag)
        .or_else(|| {
            LOCALES
                .iter()
                .filter(|_| !traditional)
                .find(|l| l.code.split('-').next().is_some_and(|c| c.eq_ignore_ascii_case(&language)))
        })
        .unwrap_or(&LOCALES[0])
}

/// Shows the language for `setting` from now on.
pub fn apply(setting: &str) {
    let locale = resolve(setting, &crate::format::system_locale());
    let index = LOCALES.iter().position(|l| std::ptr::eq(l, locale)).unwrap_or(0);
    CURRENT.store(index, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::{LOCALES, Plural, draft_note_in, en, fill, pick, plural_in, resolve, slots, text_in};

    fn index(code: &str) -> usize {
        LOCALES.iter().position(|l| l.code == code).unwrap()
    }

    #[test]
    fn system_follows_the_computer_and_falls_back_to_english() {
        assert_eq!(resolve("", "en_GB.UTF-8").code, "en");
        assert_eq!(resolve("", "de_DE.UTF-8").code, "de");
        assert_eq!(resolve("", "pt_BR.UTF-8").code, "pt-BR");
        assert_eq!(resolve("", "pt_PT").code, "pt-BR", "the nearest Portuguese");
        assert_eq!(resolve("", "sv-SE").code, "sv");
        assert_eq!(resolve("", "zh_CN.UTF-8").code, "zh");
        assert_eq!(resolve("", "zh-Hans-CN").code, "zh");
        assert_eq!(resolve("", "zh_TW").code, "en", "Traditional Chinese isn't Simplified");
        assert_eq!(resolve("", "zh-Hant").code, "en");
        assert_eq!(resolve("", "nl_NL").code, "en", "a language Orbit lacks");
        assert_eq!(resolve("", "").code, "en");
        assert_eq!(resolve("en", "fr_FR").code, "en", "a choice beats the computer's");
        assert_eq!(resolve("EN-us", "").code, "en");
        assert_eq!(resolve("ja", "en_US").code, "ja");
    }

    #[test]
    fn values_fill_their_slots() {
        assert_eq!(fill("Continue “{title}” on {machine}", &[("title", "Fix"), ("machine", "studio")]), "Continue “Fix” on studio");
        assert_eq!(slots("{b} and {a}, not {} or { x }"), ["a", "b"]);
    }

    #[test]
    fn only_english_is_reviewed() {
        assert!(!LOCALES[0].draft && LOCALES[0].code == "en");
        assert!(LOCALES[1..].iter().all(|l| l.draft), "a reviewed language drops its draft mark by hand");
        let codes: Vec<&str> = LOCALES.iter().map(|l| l.code).collect();
        assert_eq!(codes, ["en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru", "sv", "zh"]);
    }

    #[test]
    fn a_draft_says_so_in_its_own_words() {
        assert_eq!(draft_note_in(0), None, "English is no draft");
        let de = index("de");
        let note = draft_note_in(de).unwrap();
        assert_eq!(note, text_in(de, "general.language.draft"));
        assert_ne!(note, text_in(0, "general.language.draft"), "the note is in German");
    }

    #[test]
    fn a_missing_key_falls_back_to_english() {
        // A table with one key of two: the other reads English.
        let english: HashMap<&'static str, &'static str> = [("a", "Open"), ("b", "Close")].into();
        let german: HashMap<&'static str, &'static str> = [("a", "Öffnen")].into();
        assert_eq!(pick(Some(&german), &english, "a"), Some("Öffnen"));
        assert_eq!(pick(Some(&german), &english, "b"), Some("Close"));
        assert_eq!(pick(Some(&german), &english, "c"), None);
        // The shipped tables: a German key in German, an unknown key as
        // itself, an unknown language in English.
        let de = index("de");
        assert_ne!(text_in(de, "general.language"), text_in(0, "general.language"));
        assert_eq!(text_in(de, "no.such.key"), "no.such.key");
        assert_eq!(text_in(99, "general.language"), text_in(0, "general.language"));
    }

    #[test]
    fn plural_rules_pick_the_form() {
        assert_eq!([0, 1, 2].map(|n| Plural::OneOther.form(n)), ["other", "one", "other"]);
        assert_eq!([0, 1, 2].map(|n| Plural::ZeroOneOther.form(n)), ["one", "one", "other"]);
        assert_eq!([1, 2, 5, 11, 12, 21, 22, 25, 111, 104].map(|n| Plural::Slavic.form(n)), [
            "one", "few", "many", "many", "many", "one", "few", "many", "many", "few"
        ]);
        assert_eq!(Plural::Other.form(1), "other");
        assert_eq!(plural_in(0, "sidebar.projects_shown", 1), "1 shown");
        assert_eq!(plural_in(0, "sidebar.status.background_agents", 1), "1 background agent working");
        assert_eq!(plural_in(0, "sidebar.status.background_agents", 3), "3 background agents working");
        let ru = index("ru");
        // The words around the number, not the number, differ.
        let forms: HashSet<String> =
            [1, 3, 5].iter().map(|n| plural_in(ru, "sidebar.status.background_agents", *n).replace(&n.to_string(), "#")).collect();
        assert_eq!(forms.len(), 3, "Russian has three forms for whole numbers: {forms:?}");
        assert!(plural_in(ru, "sidebar.status.background_agents", 21).starts_with("21 "));
    }

    /// The English keys that are forms of a counted string, by base.
    fn plural_bases() -> HashSet<&'static str> {
        en::TABLE.iter().filter_map(|(k, _)| k.strip_suffix(".other")).collect()
    }

    #[test]
    fn every_table_has_unique_keys_and_only_englishs_keys() {
        let english: HashSet<&str> = en::TABLE.iter().map(|(k, _)| *k).collect();
        assert_eq!(english.len(), en::TABLE.len(), "a key is in the English table twice");
        let bases = plural_bases();
        for base in &bases {
            assert!(english.contains(format!("{base}.one").as_str()), "en: {base} has no one form");
        }
        for locale in LOCALES {
            let keys: HashSet<&str> = locale.table.iter().map(|(k, _)| *k).collect();
            assert_eq!(keys.len(), locale.table.len(), "{}: a key is in the table twice", locale.code);
            for (key, text) in locale.table {
                let form = key.rsplit_once('.').filter(|(base, _)| bases.contains(base));
                let known = english.contains(key) || form.is_some_and(|(_, f)| locale.plural.forms().contains(&f));
                assert!(known, "{}: {key} isn't an English key or one of its plural forms", locale.code);
                assert!(!text.trim().is_empty(), "{}: {key} is empty", locale.code);
            }
        }
    }

    /// Every language has every English key and every plural form its rule
    /// needs.
    #[test]
    fn every_locale_has_every_key() {
        let bases = plural_bases();
        for locale in LOCALES {
            let keys: HashSet<&str> = locale.table.iter().map(|(k, _)| *k).collect();
            let missing: Vec<String> = en::TABLE
                .iter()
                .map(|(k, _)| (*k).to_owned())
                .chain(bases.iter().flat_map(|b| locale.plural.forms().iter().map(move |f| format!("{b}.{f}"))))
                .filter(|k| !keys.contains(k.as_str()))
                .collect();
            assert!(missing.is_empty(), "{} lacks:\n{}", locale.code, missing.join("\n"));
        }
    }

    /// A translation has the same `{slots}` as English (a plural form the
    /// same as English's `other`).
    #[test]
    fn every_translation_keeps_the_placeholders() {
        let english: HashMap<&str, &str> = en::TABLE.iter().copied().collect();
        let mut wrong = Vec::new();
        for locale in &LOCALES[1..] {
            for (key, text) in locale.table {
                let source = english.get(key).copied().or_else(|| {
                    let (base, _) = key.rsplit_once('.')?;
                    english.get(format!("{base}.other").as_str()).copied()
                });
                let Some(source) = source else { continue };
                if slots(text) != slots(source) {
                    wrong.push(format!("{}: {key}: {:?} vs English {:?}", locale.code, slots(text), slots(source)));
                }
            }
        }
        assert!(wrong.is_empty(), "placeholders differ:\n{}", wrong.join("\n"));
    }

    /// Every `t!(…)` and `tn!(…)` in the code names a key (or plural
    /// group) the English table has.
    #[test]
    fn every_key_the_code_uses_is_in_the_english_table() {
        let english: HashSet<&str> = en::TABLE.iter().map(|(k, _)| *k).collect();
        let mut missing = Vec::new();
        let mut used = 0;
        let mut stack = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|x| x != "rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for (open, counted) in [(concat!("t", "!(\""), false), (concat!("tn", "!(\""), true)] {
                    let mut rest = text.as_str();
                    while let Some(ix) = rest.find(open) {
                        // `t!`, not the end of `format!` or `print!`.
                        let whole = rest[..ix].chars().next_back().is_none_or(|c| !c.is_alphanumeric() && c != '_');
                        rest = &rest[ix + open.len()..];
                        if !whole {
                            continue;
                        }
                        let Some(end) = rest.find('"') else { break };
                        let key = &rest[..end];
                        used += 1;
                        let found = if counted {
                            english.contains(format!("{key}.one").as_str()) && english.contains(format!("{key}.other").as_str())
                        } else {
                            english.contains(key)
                        };
                        if !found {
                            missing.push(format!("{}: {key}", path.display()));
                        }
                    }
                }
            }
        }
        assert!(used > 0, "no t!(…) found: the scan is broken");
        assert!(missing.is_empty(), "keys missing from i18n/en.rs:\n{}", missing.join("\n"));
    }
}
