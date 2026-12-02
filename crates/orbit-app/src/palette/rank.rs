//! How the palette matches and orders rows: where a query matches a label
//! (so the row can show it), and what the palette remembers between uses
//! (how often and how lately each row was picked, and the row last picked
//! for each query).

use std::ops::Range;

use serde::{Deserialize, Serialize};

/// Where a query matched a text, and how well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    /// Higher is better.
    pub score: i32,
    /// Byte ranges of the text that matched, in order.
    pub ranges: Vec<Range<usize>>,
}

/// Scores of the kinds of match, best first.
const AT_START: i32 = 100;
const AT_WORD: i32 = 80;
const INSIDE: i32 = 60;
const SCATTERED: i32 = 40;

/// How well `query` matches `text`, `None` when it does not. The start of
/// the text beats the start of a word, which beats a substring, which beats
/// letters in order ("pst" finds "Parser streams tokens"); letters spread
/// too far apart do not count. Case is ignored.
pub fn find(query: &str, text: &str) -> Option<Match> {
    let query: Vec<char> = query.trim().chars().map(fold).collect();
    if query.is_empty() {
        return Some(Match { score: 0, ranges: Vec::new() });
    }
    // Each char of the text, lowercased (its first lowercase char: enough to
    // compare letters), with where it starts.
    let chars: Vec<(usize, char)> = text.char_indices().map(|(at, c)| (at, fold(c))).collect();
    let byte = |ix: usize| chars.get(ix).map_or(text.len(), |(at, _)| *at);
    let matches_at = |ix: usize| query.iter().enumerate().all(|(j, q)| chars.get(ix + j).is_some_and(|(_, c)| c == q));
    let run = |ix: usize| {
        let range: Range<usize> = byte(ix)..byte(ix + query.len());
        vec![range]
    };
    if matches_at(0) {
        return Some(Match { score: AT_START, ranges: run(0) });
    }
    let word_start = |ix: usize| ix > 0 && !chars[ix - 1].1.is_alphanumeric() && chars[ix].1.is_alphanumeric();
    if let Some(ix) = (1..chars.len()).find(|&ix| word_start(ix) && matches_at(ix)) {
        return Some(Match { score: AT_WORD, ranges: run(ix) });
    }
    if let Some(ix) = (1..chars.len()).find(|&ix| matches_at(ix)) {
        return Some(Match { score: INSIDE, ranges: run(ix) });
    }
    // Letters in order, worth less the more spread out they are.
    let letters: Vec<char> = query.into_iter().filter(|c| !c.is_whitespace()).collect();
    let mut positions = Vec::with_capacity(letters.len());
    let mut from = 0;
    for letter in &letters {
        let ix = (from..chars.len()).find(|&ix| chars[ix].1 == *letter)?;
        positions.push(ix);
        from = ix + 1;
    }
    let (first, last) = (*positions.first()?, *positions.last()?);
    let spread = last - first;
    if spread > (letters.len() * 2).max(8) {
        return None;
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for ix in positions {
        let range = byte(ix)..byte(ix + 1);
        match ranges.last_mut() {
            Some(last) if last.end == range.start => last.end = range.end,
            _ => ranges.push(range),
        }
    }
    Some(Match { score: (SCATTERED - spread as i32).max(1), ranges })
}

/// A char as compared: its first lowercase char (enough to compare
/// letters), with Greek final sigma `ς` read as `σ`, so a query typed with
/// `ς` finds a title in capitals (`ΣΣ` lowercases to `σσ`) and the reverse.
pub fn fold(c: char) -> char {
    match c.to_lowercase().next().unwrap_or(c) {
        'ς' => 'σ',
        lower => lower,
    }
}

/// The best match of `query` among `words` (a space-separated list of
/// search terms), with the word it matched: why a row was found.
pub fn find_word<'a>(query: &str, words: &'a str) -> Option<(Match, &'a str)> {
    words
        .split_whitespace()
        .filter_map(|word| find(query, word).map(|m| (m, word)))
        .max_by_key(|(m, _)| m.score)
}

/// Byte ranges of `text` that contain `needle`, ignoring case: how the
/// engine's message search matched.
pub fn substrings(needle: &str, text: &str) -> Vec<Range<usize>> {
    let needle: Vec<char> = needle.trim().chars().map(fold).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = text.char_indices().map(|(at, c)| (at, fold(c))).collect();
    let byte = |ix: usize| chars.get(ix).map_or(text.len(), |(at, _)| *at);
    let mut ranges = Vec::new();
    let mut ix = 0;
    while ix + needle.len() <= chars.len() {
        if needle.iter().enumerate().all(|(j, n)| chars[ix + j].1 == *n) {
            ranges.push(byte(ix)..byte(ix + needle.len()));
            ix += needle.len();
        } else {
            ix += 1;
        }
    }
    ranges
}

/// How a message search hit is highlighted and what the find bar searches
/// when it is opened: the whole query where the excerpt holds it, else each
/// word of it where a word starts (the engine matched the words apart), and
/// the longest word for the find bar.
pub fn message_ranges(query: &str, excerpt: &str) -> (Vec<Range<usize>>, String) {
    let whole = substrings(query, excerpt);
    if !whole.is_empty() || query.split_whitespace().nth(1).is_none() {
        return (whole, query.trim().to_owned());
    }
    let starts_word = |at: usize| excerpt[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
    let mut ranges: Vec<Range<usize>> =
        query.split_whitespace().flat_map(|word| substrings(word, excerpt)).filter(|r| starts_word(r.start)).collect();
    ranges.sort_by_key(|r| r.start);
    ranges.dedup_by(|b, a| b.start < a.end);
    let longest = query.split_whitespace().max_by_key(|w| w.chars().count()).unwrap_or_default().to_owned();
    (ranges, longest)
}

// ── Memory ───────────────────────────────────────────────────────────────

/// Rows remembered at most.
const MAX_PICKS: usize = 200;
/// Queries remembered at most.
const MAX_QUERIES: usize = 100;
const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;

/// What the palette remembers on this computer (`shell.json`): rows by a
/// stable key (`t:<thread>`, `c:<command>`, …).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaletteMemory {
    /// How often and how lately each row was picked, most recent first.
    pub picks: Vec<Pick>,
    /// The row last picked for each query, most recent first.
    pub last: Vec<QueryPick>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pick {
    pub key: String,
    pub count: u32,
    pub last_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct QueryPick {
    /// Trimmed and lowercased.
    pub query: String,
    pub key: String,
}

/// A query as the memory keys it.
fn normal(query: &str) -> String {
    query.trim().to_lowercase()
}

impl PaletteMemory {
    /// Notes that the row `key` was picked for `query` at `now_ms`.
    pub fn record(&mut self, query: &str, key: &str, now_ms: u64) {
        let mut pick = match self.picks.iter().position(|p| p.key == key) {
            Some(ix) => self.picks.remove(ix),
            None => Pick { key: key.to_owned(), ..Pick::default() },
        };
        pick.count = pick.count.saturating_add(1);
        pick.last_ms = now_ms;
        self.picks.insert(0, pick);
        self.picks.truncate(MAX_PICKS);
        let query = normal(query);
        // An empty query lists the usual rows; remembering a pick for it
        // would reorder the palette as it opens.
        if !query.is_empty() {
            self.last.retain(|q| q.query != query);
            self.last.insert(0, QueryPick { query, key: key.to_owned() });
            self.last.truncate(MAX_QUERIES);
        }
    }

    /// The row last picked for `query`, if any.
    pub fn last_pick(&self, query: &str) -> Option<&str> {
        let query = normal(query);
        if query.is_empty() {
            return None;
        }
        self.last.iter().find(|q| q.query == query).map(|q| q.key.as_str())
    }

    /// How much picking `key` before lifts it now: more for more picks,
    /// less the longer ago the last one was. 0 for a row never picked; at
    /// most about 25.
    pub fn frecency(&self, key: &str, now_ms: u64) -> i32 {
        let Some(pick) = self.picks.iter().find(|p| p.key == key) else { return 0 };
        let age = now_ms.saturating_sub(pick.last_ms);
        let recency = match age {
            a if a < HOUR_MS => 1.0,
            a if a < DAY_MS => 0.8,
            a if a < 7 * DAY_MS => 0.5,
            a if a < 30 * DAY_MS => 0.25,
            _ => 0.1,
        };
        let frequency = (1.0 + f64::from(pick.count.min(30))).ln() * 7.3;
        (frequency * recency).round() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_starts_beat_substrings_beat_scattered_letters() {
        let start = find("pars", "Parser streams tokens").unwrap();
        let word = find("stre", "Parser streams tokens").unwrap();
        let inside = find("ream", "Parser streams tokens").unwrap();
        let scattered = find("pst", "Parser streams tokens").unwrap();
        assert!(start.score > word.score && word.score > inside.score && inside.score > scattered.score);
        assert_eq!(find("xyz", "Parser"), None);
        assert_eq!(find("", "anything").map(|m| m.score), Some(0));
    }

    #[test]
    fn matches_say_where_they_are() {
        let text = "Make the parser stream tokens";
        assert_eq!(find("pars", text).unwrap().ranges, vec![9..13]);
        assert_eq!(find("MAKE", text).unwrap().ranges, vec![0..4]);
        // Letters in order: each run of them is one range.
        let m = find("mkth", text).unwrap();
        assert_eq!(m.ranges, vec![0..1, 2..3, 5..7]);
        // Non-ASCII text keeps its byte offsets.
        let text = "Résumé builder";
        let m = find("sum", text).unwrap();
        assert_eq!(&text[m.ranges[0].clone()], "sum");
    }

    #[test]
    fn letters_spread_across_a_long_title_do_not_match() {
        assert!(find("pars", "Add Playwright tests for checkout").is_none());
        assert!(find("pars", "pa rs").is_some());
        assert!(find("restart", "Profile cold start on Windows").is_none());
    }

    #[test]
    fn a_keyword_explains_the_match() {
        let (m, word) = find_word("sched", "schedule cron recurring").unwrap();
        assert_eq!(word, "schedule");
        assert_eq!(m.score, AT_START);
        assert!(find_word("zzz", "schedule cron").is_none());
    }

    #[test]
    fn substrings_follow_the_engines_case_insensitive_match() {
        let text = "The Tokenizer yields tokens";
        assert_eq!(substrings("token", text), vec![4..9, 21..26]);
        assert!(substrings("  ", text).is_empty());
    }

    #[test]
    fn the_memory_ranks_by_frequency_and_recency_and_remembers_the_last_pick() {
        let now = 100 * DAY_MS;
        let mut memory = PaletteMemory::default();
        for _ in 0..5 {
            memory.record("pa", "t:1", now);
        }
        memory.record("par", "t:2", now - 20 * DAY_MS);
        assert!(memory.frecency("t:1", now) > memory.frecency("t:2", now));
        assert_eq!(memory.frecency("t:3", now), 0);
        assert!(memory.frecency("t:1", now) <= 26);
        // Old picks count for less.
        assert!(memory.frecency("t:1", now + 60 * DAY_MS) < memory.frecency("t:1", now));
        assert_eq!(memory.last_pick(" PA "), Some("t:1"));
        memory.record("pa", "c:Inbox", now);
        assert_eq!(memory.last_pick("pa"), Some("c:Inbox"));
        assert_eq!(memory.last_pick(""), None);
        memory.record("", "t:9", now);
        assert_eq!(memory.last_pick(""), None, "an empty query is not remembered");
        assert_eq!(memory.picks[0].key, "t:9", "but the pick counts");
    }

    #[test]
    fn message_hits_found_by_words_highlight_each_word() {
        let (ranges, find) = message_ranges("fix ci", "CI broke, fix it");
        assert_eq!(ranges, vec![0..2, 10..13]);
        assert_eq!(find, "fix");
        // The whole query, when the excerpt has it.
        let (ranges, find) = message_ranges("fix it", "CI broke, fix it");
        assert_eq!(ranges, vec![10..16]);
        assert_eq!(find, "fix it");
        // Not inside a word.
        assert_eq!(message_ranges("fix ci", "prefix, fix the CI").0, vec![8..11, 16..18]);
    }

    #[test]
    fn greek_final_sigma_matches_capital_sigma() {
        // A prefix typed ending in final sigma finds the title in capitals.
        let m = find("βας", "ΒΑΣΗ").expect("found");
        assert_eq!(m.score, AT_START);
        assert_eq!(m.ranges, vec![0.."ΒΑΣ".len()]);
        assert!(find("οδυσσεας", "ΟΔΥΣΣΕΑΣ").is_some());
        // And the reverse: a capital query finds a word ending in ς.
        assert!(find("ΟΔΥΣΣΕΑΣ", "Οδυσσέας").is_none(), "accents still count");
        assert!(find("λογος", "ο λόγος μας").is_none());
        assert!(find("μας", "ο λόγος μαΣ").is_some());
        assert_eq!(substrings("βας", "ΒΑΣΗ ΒΑΣ"), vec![0.."ΒΑΣ".len(), "ΒΑΣΗ ".len().."ΒΑΣΗ ΒΑΣ".len()]);
    }

    #[test]
    fn the_memory_stays_small() {
        let mut memory = PaletteMemory::default();
        for i in 0..500 {
            memory.record(&format!("q{i}"), &format!("t:{i}"), i);
        }
        assert_eq!(memory.picks.len(), MAX_PICKS);
        assert_eq!(memory.last.len(), MAX_QUERIES);
        assert_eq!(memory.picks[0].key, "t:499");
    }
}
