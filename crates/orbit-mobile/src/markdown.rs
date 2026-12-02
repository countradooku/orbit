//! Markdown editing in the phone's composer, the desktop composer's rules
//! (WP4) on a text field that reports only its new text: the message stays
//! Markdown source, and a new line typed in a list continues it.
//!
//! * In a list item (`- `, `* `, `2. `, `- [ ] `, `> `) a new line starts
//!   the next item, numbered one up; in an empty item it ends the list
//!   (the marker goes), or steps out one level when nested.
//! * A new line after an opening code fence closes the block below, when
//!   nothing closes it yet.
//!
//! [`on_change`] compares the text before and after a change and returns
//! the text to show instead, or `None` to keep what was typed.

/// Spaces one nesting level adds.
const LIST_INDENT: &str = "  ";

struct ListItem<'a> {
    indent: &'a str,
    /// The marker with its space: `- `, `3. `, `- [ ] `, `> `.
    marker: String,
    /// The next item's marker.
    next: String,
    /// Nothing after the marker.
    empty: bool,
}

fn list_item(line: &str) -> Option<ListItem<'_>> {
    let indent_len = line.len() - line.trim_start_matches(' ').len();
    let (indent, rest) = line.split_at(indent_len);
    let (marker, next) = if let Some(after) = rest.strip_prefix("- [ ] ").or_else(|| rest.strip_prefix("- [x] ")) {
        let _ = after;
        (rest[..6].to_owned(), "- [ ] ".to_owned())
    } else if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        (rest[..2].to_owned(), rest[..2].to_owned())
    } else if rest.starts_with("> ") {
        ("> ".to_owned(), "> ".to_owned())
    } else {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let tail = &rest[digits..];
        if digits == 0 || digits > 9 || !(tail.starts_with(". ") || tail.starts_with(") ")) {
            return None;
        }
        let n: u64 = rest[..digits].parse().ok()?;
        let close = &tail[..1];
        (format!("{n}{close} "), format!("{}{close} ", n + 1))
    };
    let empty = rest[marker.len()..].trim().is_empty();
    Some(ListItem { indent, marker, next, empty })
}

fn is_fence(line: &str) -> bool {
    line.trim_start().starts_with("```")
}

/// Whether the line starting at `line_start` sits inside a code block: an
/// odd number of fence lines above it.
fn in_code_block(text: &str, line_start: usize) -> bool {
    text[..line_start].lines().filter(|l| is_fence(l)).count() % 2 == 1
}

/// Where one `\n` was inserted into `old` to make `new`, if that is the
/// whole change.
fn inserted_newline(old: &str, new: &str) -> Option<usize> {
    if new.len() != old.len() + 1 {
        return None;
    }
    let mut at = old.bytes().zip(new.bytes()).position(|(a, b)| a != b).unwrap_or(old.len());
    if !(new.as_bytes()[at] == b'\n' && new[at + 1..] == old[at..]) {
        return None;
    }
    // After a run of new lines the insertion could be anywhere in it: take
    // the first place, the end of the line the caret was on.
    while at > 0 && old.as_bytes()[at - 1] == b'\n' {
        at -= 1;
    }
    Some(at)
}

/// The text to show after the field changed from `old` to `new`, when a
/// Markdown rule applies to the change; `None` keeps `new`.
pub fn on_change(old: &str, new: &str) -> Option<String> {
    let at = inserted_newline(old, new)?;
    let line_start = old[..at].rfind('\n').map_or(0, |i| i + 1);
    let line_end = old[at..].find('\n').map_or(old.len(), |i| at + i);
    let line = &old[line_start..line_end];
    if in_code_block(old, line_start) {
        return None;
    }
    // An opening fence: close the block, caret on the empty line inside.
    if is_fence(line) && at == line_end {
        let closed_below = old[line_end..].lines().any(is_fence);
        if !closed_below {
            let indent = &line[..line.len() - line.trim_start().len()];
            return Some(format!("{}\n\n{indent}```{}", &old[..at], &old[at..]));
        }
        return None;
    }
    let item = list_item(line)?;
    // Only a new line at the end of the item's text continues the list.
    if at < line_start + item.indent.len() + item.marker.len() {
        return None;
    }
    if item.empty {
        // An empty item ends the list, or steps out a level.
        let outdented = item.indent.strip_prefix(LIST_INDENT);
        let replacement = match outdented {
            Some(indent) => format!("{indent}{}", item.marker),
            None => String::new(),
        };
        return Some(format!("{}{replacement}{}", &old[..line_start], &old[line_end..]));
    }
    Some(format!("{}\n{}{}{}", &old[..at], item.indent, item.next, &old[at..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed_newline(text: &str) -> Option<String> {
        on_change(text, &format!("{text}\n"))
    }

    #[test]
    fn lists_continue_and_end() {
        assert_eq!(typed_newline("- one").as_deref(), Some("- one\n- "));
        assert_eq!(typed_newline("Todo:\n9. nine").as_deref(), Some("Todo:\n9. nine\n10. "));
        assert_eq!(typed_newline("- [x] done").as_deref(), Some("- [x] done\n- [ ] "));
        assert_eq!(typed_newline("> quote").as_deref(), Some("> quote\n> "));
        assert_eq!(typed_newline("  - nested").as_deref(), Some("  - nested\n  - "));
        // An empty item ends the list, or steps out.
        assert_eq!(typed_newline("- one\n- ").as_deref(), Some("- one\n"));
        assert_eq!(typed_newline("- one\n  - ").as_deref(), Some("- one\n- "));
        // Plain text and other edits keep what was typed.
        assert_eq!(typed_newline("hello"), None);
        assert_eq!(on_change("- one", "- one!"), None);
    }

    #[test]
    fn a_new_line_in_the_middle_of_a_list_inserts_an_item_there() {
        assert_eq!(on_change("- a\n- b", "- a\n\n- b").as_deref(), Some("- a\n- \n- b"));
    }

    #[test]
    fn fences_close_and_code_blocks_are_left_alone() {
        assert_eq!(typed_newline("```rust").as_deref(), Some("```rust\n\n```"));
        assert_eq!(on_change("```\n- x\n```", "```\n- x\n\n```"), None);
        assert_eq!(on_change("```rust\n```", "```rust\n\n```"), None);
    }
}
