//! The interface language: a key table, English as the source, and the
//! "System" choice.
//!
//! Strings go through [`t!`] by key (`t!("general.group.labs")`); [`fill`] puts
//! values into a string's `{name}` slots. Each language is a table of keys
//! to text ([`Locale`]); English ([`en::TABLE`]) is the source every key
//! must be in, and a key another language lacks falls back to it. Settings ›
//! General › Language picks one, or "System", which follows the
//! computer's language when Orbit has it and English otherwise. The choice
//! is this computer's (`ShellPrefs::language`), not the host's.
//!
//! Only English ships: the other languages T3 Code has (German, Spanish,
//! French, Japanese, Korean, Brazilian Portuguese, Russian, Swedish,
//! Chinese) wait on people reviewing drafted tables (docs/PARITY.md,
//! "Translations"). A test fails on a key used in the code that the
//! English table lacks.

pub mod en;

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// One interface language.
pub struct Locale {
    /// BCP 47 (`en`, `pt-BR`).
    pub code: &'static str,
    /// Its name in itself ("English", "Deutsch").
    pub name: &'static str,
    pub table: &'static [(&'static str, &'static str)],
}

/// The languages Orbit has, English first.
pub const LOCALES: &[Locale] = &[Locale { code: "en", name: "English", table: en::TABLE }];

/// The language shown: an index into [`LOCALES`].
static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// Each language's table as a map, built on first use.
fn maps() -> &'static Vec<HashMap<&'static str, &'static str>> {
    static MAPS: OnceLock<Vec<HashMap<&'static str, &'static str>>> = OnceLock::new();
    MAPS.get_or_init(|| LOCALES.iter().map(|l| l.table.iter().copied().collect()).collect())
}

/// The text for `key` in the language shown, else in English, else the
/// key itself (a test keeps that from happening).
pub fn text(key: &'static str) -> &'static str {
    let maps = maps();
    let current = CURRENT.load(Ordering::Relaxed).min(maps.len() - 1);
    maps[current].get(key).or_else(|| maps[0].get(key)).copied().unwrap_or(key)
}

/// The string for a key: `t!("general.group.labs")`.
#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::i18n::text($key)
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

/// The language for a setting (`""` is System) on a computer whose
/// language is `system` (`de_DE.UTF-8`, `pt-BR`, `en_GB`): the language
/// named, or the computer's when Orbit has it (by language and region, then
/// by language), else English.
pub fn resolve(setting: &str, system: &str) -> &'static Locale {
    let wanted = if setting.trim().is_empty() { system } else { setting };
    let tag = wanted.split(['.', '@']).next().unwrap_or_default().replace('_', "-").to_ascii_lowercase();
    let language = tag.split('-').next().unwrap_or_default().to_owned();
    LOCALES
        .iter()
        .find(|l| l.code.to_ascii_lowercase() == tag)
        .or_else(|| LOCALES.iter().find(|l| l.code.split('-').next().is_some_and(|c| c.eq_ignore_ascii_case(&language))))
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
    use super::{LOCALES, en, fill, resolve};

    #[test]
    fn system_follows_the_computer_and_falls_back_to_english() {
        assert_eq!(resolve("", "en_GB.UTF-8").code, "en");
        assert_eq!(resolve("", "de_DE.UTF-8").code, "en", "no German yet");
        assert_eq!(resolve("", "").code, "en");
        assert_eq!(resolve("en", "fr_FR").code, "en");
        assert_eq!(resolve("EN-us", "").code, "en");
    }

    #[test]
    fn values_fill_their_slots() {
        assert_eq!(fill("Continue “{title}” on {machine}", &[("title", "Fix"), ("machine", "studio")]), "Continue “Fix” on studio");
    }

    #[test]
    fn every_table_has_unique_keys_and_only_englishs_keys() {
        let english: std::collections::HashSet<&str> = en::TABLE.iter().map(|(k, _)| *k).collect();
        assert_eq!(english.len(), en::TABLE.len(), "a key is in the English table twice");
        for locale in LOCALES {
            for (key, text) in locale.table {
                assert!(english.contains(key), "{}: {key} isn't an English key", locale.code);
                assert!(!text.trim().is_empty(), "{}: {key} is empty", locale.code);
            }
        }
    }

    /// Every `t!(…)` in the code names a key the English table has.
    #[test]
    fn every_key_the_code_uses_is_in_the_english_table() {
        let english: std::collections::HashSet<&str> = en::TABLE.iter().map(|(k, _)| *k).collect();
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
                let mut rest = text.as_str();
                let open = concat!("t", "!(\"");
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
                    if !english.contains(key) {
                        missing.push(format!("{}: {key}", path.display()));
                    }
                }
            }
        }
        assert!(used > 0, "no t!(…) found: the scan is broken");
        assert!(missing.is_empty(), "keys missing from i18n/en.rs:\n{}", missing.join("\n"));
    }
}
