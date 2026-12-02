//! Where a message search query matches a message, and the excerpt shown
//! for it.
//!
//! * The whole query as typed matches anywhere, ignoring case (`cache miss`
//!   in "a Cache Miss").
//! * Otherwise every word of the query must start a word of the message, in
//!   any order (`fix ci` finds "CI broke, fix it", not "prefix").
//! * The excerpt starts just before the shortest stretch holding every word,
//!   so it shows them all. A short filter word (one or two letters, `to`)
//!   far from the rest would push the words that matter out of the excerpt,
//!   so then it starts at the longer words.
//! * Case is folded per char (lowercase, Greek final sigma read as `σ`), so
//!   positions stay char positions of the original text.

/// Chars of context before the match.
const LEAD: usize = 40;
/// Chars shown after the match starts, beyond the match itself.
const TAIL: usize = 80;
/// Words further apart than this are not "near": the excerpt cannot show
/// them together.
const NEAR_SPAN: usize = TAIL;
/// Query words this short only filter; they do not place the excerpt when
/// they are far from the rest.
const SHORT_WORD: usize = 2;

/// The excerpt shown for `text` when it matches `query`, `None` when it
/// does not.
pub(crate) fn excerpt(text: &str, query: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let (at, len) = match_at(&chars, query)?;
    let start = at.saturating_sub(LEAD);
    let snippet: String = chars[start..].iter().take(at - start + len + TAIL).collect();
    Some(format!("{}{}", if start > 0 { "…" } else { "" }, snippet.trim()))
}

/// Where `query` matches `text` (a char position) and how many chars the
/// match covers.
fn match_at(text: &[char], query: &str) -> Option<(usize, usize)> {
    let folded: Vec<char> = text.iter().map(|&c| fold(c)).collect();
    let phrase: Vec<char> = query.trim().chars().map(fold).collect();
    if phrase.is_empty() {
        return None;
    }
    if let Some(at) = find(&folded, &phrase, 0, false) {
        return Some((at, phrase.len()));
    }
    let words: Vec<Vec<char>> = query.split_whitespace().map(|w| w.chars().map(fold).collect()).collect();
    if words.len() < 2 {
        return None;
    }
    // Every word-start occurrence of each word: (start, end, word).
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();
    for (ix, word) in words.iter().enumerate() {
        let before = hits.len();
        let mut from = 0;
        while let Some(at) = find(&folded, word, from, true) {
            hits.push((at, at + word.len(), ix));
            from = at + 1;
        }
        if hits.len() == before {
            return None;
        }
    }
    hits.sort_unstable();
    let all: Vec<usize> = (0..words.len()).collect();
    let (start, end) = shortest_span(&hits, &all)?;
    let long: Vec<usize> = (0..words.len()).filter(|&ix| words[ix].len() > SHORT_WORD).collect();
    let has_short = long.len() < words.len();
    if has_short && !long.is_empty() && end - start > NEAR_SPAN {
        let (start, end) = shortest_span(&hits, &long)?;
        return Some((start, end - start));
    }
    Some((start, end - start))
}

/// The shortest stretch of `hits` (sorted by position) holding one hit of
/// each word in `words`: its start and end.
fn shortest_span(hits: &[(usize, usize, usize)], words: &[usize]) -> Option<(usize, usize)> {
    let hits: Vec<&(usize, usize, usize)> = hits.iter().filter(|h| words.contains(&h.2)).collect();
    let mut counts = vec![0usize; words.iter().max()? + 1];
    let mut covered = 0;
    let mut best: Option<(usize, usize)> = None;
    let mut left = 0;
    for right in 0..hits.len() {
        let word = hits[right].2;
        counts[word] += 1;
        if counts[word] == 1 {
            covered += 1;
        }
        while covered == words.len() {
            let start = hits[left].0;
            let end = hits[left..=right].iter().map(|h| h.1).max().unwrap_or(start);
            if best.is_none_or(|(s, e)| end - start < e - s) {
                best = Some((start, end));
            }
            let gone = hits[left].2;
            counts[gone] -= 1;
            if counts[gone] == 0 {
                covered -= 1;
            }
            left += 1;
        }
    }
    best
}

/// The first position at or after `from` where `needle` matches `text`;
/// with `word_start`, only where a word starts.
fn find(text: &[char], needle: &[char], from: usize, word_start: bool) -> Option<usize> {
    if needle.is_empty() || needle.len() > text.len() {
        return None;
    }
    (from..=text.len() - needle.len())
        .find(|&at| (!word_start || at == 0 || !text[at - 1].is_alphanumeric()) && text[at..at + needle.len()] == *needle)
}

/// A char as compared: its first lowercase char, Greek final sigma as `σ`.
fn fold(c: char) -> char {
    match c.to_lowercase().next().unwrap_or(c) {
        'ς' => 'σ',
        lower => lower,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offset(text: &str, query: &str) -> Option<usize> {
        let chars: Vec<char> = text.chars().collect();
        match_at(&chars, query).map(|(at, _)| at)
    }

    #[test]
    fn the_whole_query_matches_anywhere_ignoring_case() {
        assert_eq!(offset("a Cache Miss here", "cache miss"), Some(2));
        assert_eq!(offset("prefix", "fix"), Some(3));
        assert_eq!(excerpt("short text", "TEXT").as_deref(), Some("short text"));
        assert_eq!(excerpt("short text", "nothing"), None);
        assert_eq!(excerpt("short text", "  "), None);
    }

    #[test]
    fn every_word_must_start_a_word() {
        assert_eq!(offset("CI broke, fix it", "fix ci"), Some(0));
        let prefix = format!("fix {}prefix has CI", "unrelated words ".repeat(40));
        assert_eq!(offset(&prefix, "fix ci"), Some(0));
        assert_eq!(offset("the prefix has CI", "fix ci"), None);
        assert_eq!(offset("only fix here", "fix ci"), None);
    }

    #[test]
    fn the_excerpt_starts_where_all_the_words_are_close() {
        let text = format!("deploy early. {}CI pipeline deploy failed", "padding ".repeat(40));
        assert_eq!(offset(&text, "ci deploy"), Some(text.find("CI pipeline").unwrap()));
    }

    #[test]
    fn a_short_filter_word_far_away_does_not_hide_the_match() {
        let padding = "padding ".repeat(40);
        let text = format!("to {padding}deploy");
        assert_eq!(offset(&text, "to deploy"), Some(text.find("deploy").unwrap()));
        let shown = excerpt(&text, "to deploy").unwrap();
        assert!(shown.ends_with("deploy"), "{shown}");
        // Near each other, the excerpt starts at the short word.
        assert_eq!(offset("go to the deploy page", "to deploy"), Some(3));
    }

    #[test]
    fn positions_are_chars_of_the_original_text() {
        // `İ` lowercases to two chars; the match still lands on `deploy`.
        let text = format!("İİİ {}deploy", "x".repeat(50));
        let shown = excerpt(&text, "deploy").unwrap();
        assert!(shown.starts_with('…') && shown.ends_with("deploy"), "{shown}");
        assert_eq!(offset("ΒΑΣΗ", "βας"), Some(0));
    }
}
