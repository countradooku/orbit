//! A code fence's file name: ```` ```ts title="src/a.ts" ```` or
//! ```` ```ts src/a.ts ````, shown as the block's header.

/// The file name in a fence's meta (what follows the language), if any.
pub fn title(meta: &str) -> Option<String> {
    let meta = meta.trim();
    if meta.is_empty() {
        return None;
    }
    for key in ["title=", "file=", "filename=", "name="] {
        if let Some(at) = meta.find(key)
            && (at == 0 || meta[..at].ends_with(char::is_whitespace))
        {
            let rest = &meta[at + key.len()..];
            let value = match rest.chars().next() {
                Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or(""),
                _ => rest.split_whitespace().next().unwrap_or(""),
            };
            return (!value.trim().is_empty()).then(|| value.trim().to_owned());
        }
    }
    // A bare first word that looks like a path (`src/a.ts`, `main.rs`,
    // `a.ts:12`), not options like `{1,3}` or `showLineNumbers`.
    let word = meta.split_whitespace().next()?;
    let looks_like_file = (word.contains('/') || word.contains('.')) && !word.starts_with(['{', '[', '(']) && !word.contains('=');
    looks_like_file.then(|| word.to_owned())
}

#[cfg(test)]
mod tests {
    use super::title;

    #[test]
    fn titles_come_from_the_meta() {
        assert_eq!(title("title=\"src/a.ts\"").as_deref(), Some("src/a.ts"));
        assert_eq!(title("showLineNumbers title='a b.rs'").as_deref(), Some("a b.rs"));
        assert_eq!(title("src/a.ts").as_deref(), Some("src/a.ts"));
        assert_eq!(title("main.rs {1,3}").as_deref(), Some("main.rs"));
        assert_eq!(title("{1,3}"), None);
        assert_eq!(title("showLineNumbers"), None);
        assert_eq!(title(""), None);
    }
}
