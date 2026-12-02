//! Spell checking in the composer, with the system's languages.
//!
//! * **macOS:** the system spell checker (`NSSpellChecker`), which follows
//!   the languages in System Settings and the words the user taught it.
//! * **Linux and Windows:** Hunspell dictionaries (`spellbook`) for the
//!   system's languages, from where the system and LibreOffice keep them,
//!   or Orbit's own `dictionaries` folder (`<data>/dictionaries/en_US.dic`
//!   with its `.aff`).
//!
//! A pause in typing checks the text off the UI thread; misspelt words get
//! a wavy underline (`rich`) and their suggestions open the right-click
//! menu, with Learn Spelling. Code is not prose: code spans and blocks,
//! chips, links, paths and words like `camelCase` or `snake_case` are
//! never flagged. Settings › Composer › Check spelling turns it off.

use std::ops::Range;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui_kit::*;

use super::Composer;
use super::markdown::{self, Look};

/// How long typing pauses before the text is checked.
const PAUSE: Duration = Duration::from_millis(350);
/// Suggestions the menu offers for a word.
const MAX_SUGGESTIONS: usize = 6;

/// A spelling backend: finds misspelt words and suggests others.
pub trait Speller: Send + Sync {
    /// Whether `word` (one word, no spaces) is spelt right.
    fn is_correct(&self, word: &str) -> bool;
    /// Better spellings for `word`, best first.
    fn suggestions(&self, word: &str) -> Vec<String>;
    /// Accepts `word` from now on.
    fn learn(&self, word: &str);
    /// Which of `words` (byte ranges of `text`) are misspelt. A backend
    /// that reads whole texts faster overrides it.
    fn misspelt_in(&self, text: &str, words: &[Range<usize>]) -> Vec<Range<usize>> {
        words.iter().filter(|r| !self.is_correct(&text[(*r).clone()])).cloned().collect()
    }
    /// Whether it may run off the UI thread.
    fn off_main_thread(&self) -> bool {
        true
    }
}

/// The words of `text` worth checking, as byte ranges: letters (and
/// apostrophes inside a word), outside code, chips and links, and not code
/// itself (`camelCase`, `snake_case`, `a.b`, `src/x`, `v2`, `HTTP`).
pub fn checkable_words(text: &str, skip: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let bytes = text.len();
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|&(_, n)| n);
        let in_word = c.is_alphabetic() || (c == '\'' || c == '’') && start.is_some() && next.is_some_and(char::is_alphabetic);
        match (in_word, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                push_word(text, s..i, c, skip, &mut out);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        push_word(text, s..bytes, ' ', skip, &mut out);
    }
    out
}

fn push_word(text: &str, range: Range<usize>, after: char, skip: &[Range<usize>], out: &mut Vec<Range<usize>>) {
    let word = &text[range.clone()];
    let before = text[..range.start].chars().next_back();
    // Joined to code: `snake_case`, `a.b`, `src/x`, `v2`, `#tag`, `@path`.
    let joined = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit() || "_./\\#@$:=-<>".contains(c));
    let code_like = joined(before) && before != Some('-')
        || (joined(Some(after)) && after != '-' && after != ':')
        || word.chars().skip(1).any(char::is_uppercase)
        || word.chars().count() < 2;
    let skipped = skip.iter().any(|s| s.start < range.end && range.start < s.end);
    if !code_like && !skipped {
        out.push(range);
    }
}

/// What the checker leaves alone in `text`: code, links' addresses, URLs.
pub fn not_prose(text: &str) -> Vec<Range<usize>> {
    let mut skip: Vec<Range<usize>> = markdown::looks(text, usize::MAX)
        .into_iter()
        .filter(|(_, look)| matches!(look, Look::Code | Look::FarMarker | Look::Marker))
        .map(|(r, _)| r)
        .collect();
    // Bare addresses.
    let mut at = 0;
    for word in text.split_whitespace() {
        let start = text[at..].find(word).map_or(at, |i| at + i);
        at = start + word.len();
        if word.contains("://") || word.starts_with("www.") {
            skip.push(start..at);
        }
    }
    skip
}

/// The misspelt words of `text`.
pub fn misspelt(speller: &dyn Speller, text: &str, chips: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut skip = not_prose(text);
    skip.extend(chips.iter().cloned());
    let words = checkable_words(text, &skip);
    speller.misspelt_in(text, &words)
}

/// The checker for this computer's languages, made once; `None` when it
/// has no dictionary.
pub fn speller() -> Option<Arc<dyn Speller>> {
    static SPELLER: OnceLock<Option<Arc<dyn Speller>>> = OnceLock::new();
    SPELLER.get_or_init(platform::speller).clone()
}

/// The composer's spelling state: the misspelt words of the text last
/// checked, and a revision that changes with them.
#[derive(Default)]
pub(super) struct Spelling {
    ranges: Vec<Range<usize>>,
    revision: u64,
    task: Option<Task<()>>,
}

impl Spelling {
    pub(super) fn ranges(&self) -> &[Range<usize>] {
        &self.ranges
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    /// The misspelt word at `offset`, if any.
    pub(super) fn word_at(&self, offset: usize) -> Option<Range<usize>> {
        self.ranges.iter().find(|r| r.start <= offset && offset <= r.end).cloned()
    }

    fn set(&mut self, ranges: Vec<Range<usize>>) {
        if self.ranges != ranges {
            self.ranges = ranges;
            self.revision += 1;
        }
    }
}

/// Replaces a misspelt word with a suggestion (the right-click menu).
#[derive(Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = composer, no_json)]
pub struct ReplaceMisspelling {
    pub start: usize,
    pub end: usize,
    pub word: String,
}

/// Accepts a word the checker flagged (the right-click menu).
#[derive(Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = composer, no_json)]
pub struct LearnSpelling {
    pub word: String,
}



impl Composer {
    /// After an edit: checks the text again once typing pauses. Words being
    /// typed keep their old marks until then; edits move them along.
    pub(super) fn schedule_spell_check(&mut self, cx: &mut Context<Self>) {
        if !settings_on(cx) {
            if !self.spell.ranges.is_empty() {
                self.spell.set(Vec::new());
            }
            self.spell.task = None;
            return;
        }
        let Some(speller) = speller() else { return };
        self.spell.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let Ok((text, chips)) = this.update(cx, |this, cx| {
                let input = this.input.read(cx);
                (input.value().to_string(), input.tokens().iter().map(|t| t.range()).collect::<Vec<_>>())
            }) else {
                return;
            };
            let checked = text.clone();
            let ranges = if speller.off_main_thread() {
                cx.background_spawn(async move { misspelt(speller.as_ref(), &checked, &chips) }).await
            } else {
                misspelt(speller.as_ref(), &checked, &chips)
            };
            let _ = this.update(cx, |this, cx| {
                // Typed meanwhile: the next pause checks again.
                if this.input.read(cx).value().as_ref() != text.as_str() {
                    return;
                }
                this.spell.set(ranges);
                cx.notify();
            });
        }));
    }

    /// The right-click menu: suggestions for the misspelt word under the
    /// caret first, then the usual editing items.
    pub(super) fn spelling_menu(
        this: &WeakEntity<Self>,
        menu: gpui_kit::component::native_menu::NativeMenu,
        cx: &mut App,
    ) -> gpui_kit::component::native_menu::NativeMenu {
        use gpui_kit::component::input::{Copy, Cut, Paste, SelectAll};
        let word = this.upgrade().and_then(|c| {
            let c = c.read(cx);
            let caret = c.input.read(cx).cursor();
            let range = c.spell.word_at(caret)?;
            let word = c.input.read(cx).value().get(range.clone())?.to_owned();
            Some((range, word))
        });
        let mut menu = menu;
        if let (Some((range, word)), Some(speller)) = (word, speller()) {
            let mut guesses = speller.suggestions(&word);
            guesses.truncate(MAX_SUGGESTIONS);
            if guesses.is_empty() {
                menu = menu.menu_with_disabled("No suggestions", true, Box::new(LearnSpelling { word: word.clone() }));
            }
            for guess in &guesses {
                menu = menu.menu(
                    guess.clone(),
                    Box::new(ReplaceMisspelling { start: range.start, end: range.end, word: guess.clone() }),
                );
            }
            menu = menu.separator().menu("Learn Spelling", Box::new(LearnSpelling { word })).separator();
        }
        menu.menu("Cut", Box::new(Cut)).menu("Copy", Box::new(Copy)).menu("Paste", Box::new(Paste)).separator().menu("Select All", Box::new(SelectAll))
    }

    pub(super) fn on_replace_misspelling(&mut self, action: &ReplaceMisspelling, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        if action.end > text.len() || !text.is_char_boundary(action.start) || !text.is_char_boundary(action.end) {
            return;
        }
        self.input.update(cx, |input, cx| {
            input.set_selected_range(action.start..action.end, cx);
            input.replace(action.word.clone(), window, cx);
        });
        self.on_text_changed(cx);
    }

    pub(super) fn on_learn_spelling(&mut self, action: &LearnSpelling, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(speller) = speller() {
            speller.learn(&action.word);
        }
        let word = action.word.clone();
        let text = self.input.read(cx).value();
        let ranges = self.spell.ranges.iter().filter(|r| text.get((*r).clone()) != Some(word.as_str())).cloned().collect();
        self.spell.set(ranges);
        cx.notify();
    }
}

fn settings_on(cx: &App) -> bool {
    crate::prefs::get(cx).spell_check
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ops::Range;
    use std::sync::Arc;

    use objc2_app_kit::NSSpellChecker;
    use objc2_foundation::{NSRange, NSString};

    use super::Speller;

    /// The system spell checker, in automatic language mode.
    struct System;

    /// `word` in UTF-16 units, for the checker's ranges.
    fn utf16_len(s: &str) -> usize {
        s.encode_utf16().count()
    }

    impl Speller for System {
        fn is_correct(&self, word: &str) -> bool {
            let checker = NSSpellChecker::sharedSpellChecker();
            let string = NSString::from_str(word);
            let found = checker.checkSpellingOfString_startingAt(&string, 0);
            // NSNotFound (a huge location) means nothing misspelt.
            found.length == 0 || found.location >= utf16_len(word)
        }

        fn suggestions(&self, word: &str) -> Vec<String> {
            let checker = NSSpellChecker::sharedSpellChecker();
            let string = NSString::from_str(word);
            let range = NSRange { location: 0, length: utf16_len(word) };
            checker
                .guessesForWordRange_inString_language_inSpellDocumentWithTag(range, &string, None, 0)
                .map(|guesses| guesses.iter().map(|g| g.to_string()).collect())
                .unwrap_or_default()
        }

        fn learn(&self, word: &str) {
            NSSpellChecker::sharedSpellChecker().learnWord(&NSString::from_str(word));
        }

        /// One pass over the whole text: the checker returns each misspelt
        /// word in turn; only the ones that are prose words count.
        fn misspelt_in(&self, text: &str, words: &[Range<usize>]) -> Vec<Range<usize>> {
            if words.is_empty() {
                return Vec::new();
            }
            let checker = NSSpellChecker::sharedSpellChecker();
            let string = NSString::from_str(text);
            // UTF-16 offset → byte offset.
            let mut bytes_at = Vec::with_capacity(text.len() + 1);
            for (i, c) in text.char_indices() {
                for _ in 0..c.len_utf16() {
                    bytes_at.push(i);
                }
            }
            bytes_at.push(text.len());
            let mut out = Vec::new();
            let mut from = 0usize;
            while from < bytes_at.len() - 1 {
                let found = checker.checkSpellingOfString_startingAt(&string, from as isize);
                if found.length == 0 || found.location < from || found.location + found.length >= bytes_at.len() {
                    break;
                }
                let range = bytes_at[found.location]..bytes_at[found.location + found.length];
                if words.contains(&range) {
                    out.push(range);
                }
                from = found.location + found.length;
            }
            out
        }

        fn off_main_thread(&self) -> bool {
            false
        }
    }

    pub(super) fn speller() -> Option<Arc<dyn Speller>> {
        let checker = NSSpellChecker::sharedSpellChecker();
        checker.setAutomaticallyIdentifiesLanguages(true);
        Some(Arc::new(System))
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, RwLock};

    use super::Speller;

    /// Hunspell dictionaries for the system's languages; a word is right
    /// when any of them knows it.
    struct Hunspell {
        dictionaries: RwLock<Vec<spellbook::Dictionary>>,
    }

    impl Speller for Hunspell {
        fn is_correct(&self, word: &str) -> bool {
            let dictionaries = self.dictionaries.read().unwrap_or_else(|e| e.into_inner());
            dictionaries.iter().any(|d| d.check(word))
        }

        fn suggestions(&self, word: &str) -> Vec<String> {
            let dictionaries = self.dictionaries.read().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            if let Some(first) = dictionaries.first() {
                first.suggest(word, &mut out);
            }
            out
        }

        fn learn(&self, word: &str) {
            let mut dictionaries = self.dictionaries.write().unwrap_or_else(|e| e.into_inner());
            if let Some(first) = dictionaries.first_mut() {
                let _ = first.add(word);
            }
            if let Some(file) = personal_file() {
                use std::io::Write as _;
                let _ = std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")));
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
                    let _ = writeln!(f, "{word}");
                }
            }
        }
    }

    /// Words the user taught Orbit, one per line.
    fn personal_file() -> Option<PathBuf> {
        Some(crate::prefs::data_dir_hint()?.join("dictionaries").join("personal.txt"))
    }

    /// Where Hunspell dictionaries live on this system.
    fn folders() -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(data) = crate::prefs::data_dir_hint() {
            out.push(data.join("dictionaries"));
        }
        if let Some(data) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| std::env::home_dir().map(|h| h.join(".local/share"))) {
            out.push(data.join("hunspell"));
        }
        let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        for dir in dirs.split(':').filter(|d| !d.is_empty()) {
            out.push(Path::new(dir).join("hunspell"));
            out.push(Path::new(dir).join("myspell/dicts"));
            out.push(Path::new(dir).join("myspell"));
        }
        for root in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(root) = std::env::var_os(root) {
                let share = Path::new(&root).join("LibreOffice/share/extensions");
                if let Ok(entries) = std::fs::read_dir(&share) {
                    out.extend(entries.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("dict-"))));
                }
            }
        }
        out
    }

    /// `en-US` → `en_US`, the way dictionary files are named.
    pub(super) fn dictionary_name(locale: &str) -> String {
        let locale = locale.split(['.', '@']).next().unwrap_or(locale);
        locale.replace('-', "_")
    }

    fn load(name: &str, folders: &[PathBuf]) -> Option<spellbook::Dictionary> {
        let language = name.split('_').next().unwrap_or(name);
        for folder in folders {
            let Ok(entries) = std::fs::read_dir(folder) else { continue };
            let mut candidates: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "dic")).collect();
            candidates.sort();
            // The exact locale first, then any of the language.
            let stem = |p: &PathBuf| p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let found = candidates.iter().find(|p| stem(p) == name).or_else(|| candidates.iter().find(|p| stem(p).split('_').next() == Some(language)));
            if let Some(dic) = found {
                let aff = dic.with_extension("aff");
                let (Ok(aff), Ok(dic)) = (std::fs::read_to_string(aff), std::fs::read_to_string(dic)) else { continue };
                if let Ok(dictionary) = spellbook::Dictionary::new(&aff, &dic) {
                    return Some(dictionary);
                }
            }
        }
        None
    }

    pub(super) fn speller() -> Option<Arc<dyn Speller>> {
        let folders = folders();
        let mut names: Vec<String> = sys_locale::get_locales().map(|l| dictionary_name(&l)).collect();
        if names.is_empty() {
            names.push("en_US".into());
        }
        names.dedup();
        let mut dictionaries: Vec<spellbook::Dictionary> = names.iter().filter_map(|n| load(n, &folders)).collect();
        if dictionaries.is_empty() {
            return None;
        }
        if let Some(words) = personal_file().and_then(|f| std::fs::read_to_string(f).ok()) {
            for word in words.lines().map(str::trim).filter(|w| !w.is_empty()) {
                let _ = dictionaries[0].add(word);
            }
        }
        Some(Arc::new(Hunspell { dictionaries: RwLock::new(dictionaries) }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use super::{Speller, checkable_words, misspelt};

    /// A speller that knows a few words.
    struct Known(Mutex<HashSet<String>>);

    impl Speller for Known {
        fn is_correct(&self, word: &str) -> bool {
            self.0.lock().unwrap().contains(&word.to_lowercase())
        }
        fn suggestions(&self, _: &str) -> Vec<String> {
            Vec::new()
        }
        fn learn(&self, word: &str) {
            self.0.lock().unwrap().insert(word.to_lowercase());
        }
    }

    fn words(text: &str) -> Vec<&str> {
        checkable_words(text, &[]).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn code_like_words_are_not_checked() {
        assert_eq!(words("Fix teh parser's bug"), vec!["Fix", "teh", "parser's", "bug"]);
        assert!(words("use snake_case and camelCase in src/main.rs or v2").iter().all(|w| ["use", "and", "in", "or"].contains(w)));
        assert_eq!(words("re-run it"), vec!["re", "run", "it"]);
        assert_eq!(words("Café déjà"), vec!["Café", "déjà"]);
    }

    #[test]
    fn misspellings_skip_code_links_and_chips() {
        let known = Known(Mutex::new(["the", "fix", "in", "see", "and"].into_iter().map(String::from).collect()));
        let text = "Fix teh bug in `fn mian` and\n```\nwrogn\n```\nsee https://exmaple.com @src/fiel.rs";
        let chip = text.find('@').unwrap()..text.len();
        let found: Vec<&str> = misspelt(&known, text, &[chip]).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, vec!["teh", "bug"]);
        known.learn("bug");
        assert!(known.is_correct("bug"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn locales_name_their_dictionaries() {
        assert_eq!(super::platform::dictionary_name("en-US"), "en_US");
        assert_eq!(super::platform::dictionary_name("de_DE.UTF-8"), "de_DE");
    }
}
