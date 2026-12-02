//! Agent credits in merge messages: the `Co-authored-by:` trailers and
//! "Generated with …" footers coding agents add to commits and pull
//! requests. With Settings › Integrations › "Remove agent credits when
//! merging" on, the message a host proposes for a merge or squash commit is
//! cleaned before the merge; human co-authors stay.
//!
//! Only whole lines go, and never inside fenced or indented code, so a
//! message that quotes a trailer as an example keeps it.

/// Addresses agents sign their co-author trailers with.
const AGENT_EMAILS: &[&str] = &[
    "noreply@anthropic.com",
    "claude@anthropic.com",
    "noreply@openai.com",
    "codex@openai.com",
    "cursoragent@cursor.com",
    "copilot@github.com",
    "noreply@github.com",
];

/// Agents named in "Generated with …" footers, longest first so "claude
/// code" wins over "claude".
const AGENT_NAMES: &[&str] = &[
    "github copilot",
    "claude code",
    "antigravity",
    "opencode",
    "copilot",
    "claude",
    "cursor",
    "codex",
    "grok",
];

/// Sites whose links in a footer are unwrapped to their text before the
/// footer is recognised ("Generated with [Claude Code](https://claude.com/…)").
const AGENT_SITES: &[&str] = &[
    "claude.ai",
    "claude.com",
    "www.anthropic.com",
    "chatgpt.com",
    "openai.com",
    "cursor.com",
    "github.com",
    "opencode.ai",
    "x.ai",
    "antigravity.google",
];

const CO_AUTHOR: &str = "co-authored-by:";

/// `message` without its agent credit lines. Unchanged (byte for byte) when
/// it has none; otherwise trailing blank lines and the final line break go
/// with them.
pub fn remove_agent_credits(message: &str) -> String {
    let mut fence: Option<(char, usize)> = None;
    let mut removed = false;
    let mut kept: Vec<&str> = Vec::new();
    for raw in message.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with("    ") || line.starts_with('\t') {
            kept.push(raw);
            continue;
        }
        if let Some((marker, len, rest)) = fence_delimiter(line) {
            match fence {
                // A backtick fence's info string holds no backtick.
                None if marker == '~' || !rest.contains('`') => fence = Some((marker, len)),
                Some((open, open_len)) if marker == open && len >= open_len && rest.trim().is_empty() => fence = None,
                _ => {}
            }
            kept.push(raw);
            continue;
        }
        if fence.is_some() {
            kept.push(raw);
            continue;
        }
        let text = line.trim();
        let text = text.strip_prefix(['-', '*']).filter(|t| t.starts_with([' ', '\t'])).map_or(text, str::trim_start);
        if is_agent_author(text) || is_generated_footer(text) {
            removed = true;
        } else {
            kept.push(raw);
        }
    }
    if !removed {
        return message.to_owned();
    }
    while kept.len() > 1 && kept.last().is_some_and(|l| l.trim_matches([' ', '\t', '\r', '\n']).is_empty()) {
        kept.pop();
    }
    let mut out = kept.concat();
    if out.ends_with('\n') {
        out.pop();
        if out.ends_with('\r') {
            out.pop();
        }
    }
    out
}

/// A fence line (up to three spaces, then three or more backticks or
/// tildes): its marker, length and the rest of the line.
fn fence_delimiter(line: &str) -> Option<(char, usize, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let body = &line[indent..];
    let marker = body.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = body.len() - body.trim_start_matches(marker).len();
    (len >= 3).then(|| (marker, len, &body[len..]))
}

/// `Co-authored-by: Name <agent@address>`. GitHub's generic noreply
/// address belongs to people too, so it counts only under Copilot's name.
fn is_agent_author(text: &str) -> bool {
    let Some(head) = text.get(..CO_AUTHOR.len()) else { return false };
    if !head.eq_ignore_ascii_case(CO_AUTHOR) || !text.ends_with('>') {
        return false;
    }
    let Some(open) = text.rfind('<').filter(|&i| i >= CO_AUTHOR.len()) else { return false };
    let email = text[open + 1..text.len() - 1].to_ascii_lowercase();
    if !AGENT_EMAILS.contains(&email.as_str()) {
        return false;
    }
    let name = text[CO_AUTHOR.len()..open].trim().to_ascii_lowercase();
    email != "noreply@github.com" || name == "copilot" || name == "github copilot"
}

/// "🤖 Generated with [Claude Code](https://claude.com/claude-code)" and
/// the like: the whole line, an agent's name and nothing more.
fn is_generated_footer(text: &str) -> bool {
    let text = unwrap_agent_links(text);
    let text = text.strip_prefix('🤖').map_or(text.as_str(), str::trim_start);
    let lower = text.to_lowercase();
    let Some(rest) = lower.strip_prefix("generated ") else { return false };
    let Some(rest) = rest.strip_prefix("with ").or_else(|| rest.strip_prefix("by ")) else { return false };
    let rest = rest.trim_start();
    let rest = rest.strip_suffix(['.', '!']).unwrap_or(rest);
    AGENT_NAMES.contains(&rest)
}

/// Markdown links to an agent's site replaced by their text.
fn unwrap_agent_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            let label = &after[..close];
            let url_start = close + 2;
            let url_end = url_start + after[url_start..].find(')')?;
            let url = &after[url_start..url_end];
            let ok = !label.is_empty() && !label.contains(['[', ']', '\n']) && is_agent_url(url);
            ok.then_some((label, url_end + 1))
        });
        match link {
            Some((label, consumed)) => {
                out.push_str(&rest[..open]);
                out.push_str(label);
                rest = &after[consumed..];
            }
            None => {
                out.push_str(&rest[..open + 1]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn is_agent_url(url: &str) -> bool {
    let Some(rest) = url.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")).map(|_| &url[8..]) else {
        return false;
    };
    if rest.contains(char::is_whitespace) || rest.contains(['[', ']', '(', ')']) {
        return false;
    }
    let host = rest.split('/').next().unwrap_or("");
    AGENT_SITES.iter().any(|site| host.eq_ignore_ascii_case(site))
}

#[cfg(test)]
mod tests {
    use super::remove_agent_credits as clean;

    #[test]
    fn agent_trailers_and_footers_go_and_people_stay() {
        let message = "Add the thing\n\nDetails here.\n\n🤖 Generated with [Claude Code](https://claude.com/claude-code)\n\nCo-authored-by: Claude <noreply@anthropic.com>\nCo-authored-by: Alice <alice@example.com>\n";
        assert_eq!(clean(message), "Add the thing\n\nDetails here.\n\n\nCo-authored-by: Alice <alice@example.com>");
        assert_eq!(clean("Fix\n\nco-authored-by: Codex <CODEX@openai.com>"), "Fix");
        assert_eq!(clean("Fix\n\n* Co-authored-by: Cursor Agent <cursoragent@cursor.com>\n\n"), "Fix");
        assert_eq!(clean("Generated by Codex."), "", "a message that was only a credit");
    }

    #[test]
    fn a_message_without_credits_is_untouched() {
        for message in ["Fix\r\n\r\nCo-authored-by: Bob <bob@example.com>\r\n", "Plain", "", "Generated with care.\n"] {
            assert_eq!(clean(message), message);
        }
    }

    #[test]
    fn githubs_noreply_address_counts_only_for_copilot() {
        assert_eq!(clean("x\nCo-authored-by: Copilot <noreply@github.com>"), "x");
        assert_eq!(clean("x\nCo-authored-by: GitHub Copilot <noreply@github.com>"), "x");
        let person = "x\nCo-authored-by: Dana <noreply@github.com>";
        assert_eq!(clean(person), person);
    }

    #[test]
    fn code_keeps_its_examples() {
        let fenced = "Docs\n\n```\nCo-authored-by: Claude <noreply@anthropic.com>\n```\n    Generated with Claude Code\n";
        assert_eq!(clean(fenced), fenced);
        let after = "```text\nGenerated with Codex\n```\nGenerated with Codex\n";
        assert_eq!(clean(after), "```text\nGenerated with Codex\n```");
        // A shorter closing fence does not close; a longer one does.
        let nested = "~~~~\n~~~\nGenerated with Codex\n~~~~~\nGenerated with Codex";
        assert_eq!(clean(nested), "~~~~\n~~~\nGenerated with Codex\n~~~~~");
    }

    #[test]
    fn only_agent_sites_are_unwrapped_and_only_whole_footers_match() {
        assert_eq!(clean("a\nGenerated with [Codex](https://chatgpt.com/codex)!"), "a");
        let elsewhere = "a\nGenerated with [Claude](https://evil.example/claude)";
        assert_eq!(clean(elsewhere), elsewhere);
        let more = "a\nGenerated with Claude Code and a lot of coffee";
        assert_eq!(clean(more), more);
        let phishing = "a\nGenerated with [Claude](https://claude.ai.evil.example/)";
        assert_eq!(clean(phishing), phishing);
    }
}
