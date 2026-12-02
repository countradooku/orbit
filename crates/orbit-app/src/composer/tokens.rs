//! Mention chips that travel by clipboard: text cut or copied from one
//! composer and pasted into another (or into the same one) gets its `@`
//! mentions back as chips, and each is looked up again in this composer's
//! workspace. One the workspace doesn't have stays a chip, drawn dashed in
//! the warning color, so a path that won't resolve here is seen before the
//! message goes.

use std::ops::Range;

use gpui_kit::component::input::{InlineToken, InputContent};
use gpui_kit::*;
use orbit_proto::*;

use super::{Composer, mention_token, trigger};

/// The id prefix of a mention this workspace doesn't have.
pub(super) const MISSING: &str = "missing:";

/// A mention chip for `path` as `text`, resolved or not.
pub(super) fn chip(path: &str, text: &str, found: bool) -> InlineToken {
    let token = mention_token(path, text);
    if found {
        return token;
    }
    InlineToken::new(format!("{MISSING}{path}"), text.to_owned()).with_label(token.label().clone())
}

/// `content` with every `@` mention outside a chip made a chip; returns
/// the new chips' paths too, to look up.
pub(super) fn with_mention_chips(content: &InputContent) -> (InputContent, Vec<String>) {
    let text = content.text().to_string();
    let mut next = content.clone();
    let mut added = Vec::new();
    for range in trigger::mention_ranges(&text) {
        let overlaps = content.tokens().iter().any(|t| t.range().start < range.end && range.start < t.range().end);
        if overlaps {
            continue;
        }
        let mention = &text[range.clone()];
        let path = trigger::mention_path(mention).to_owned();
        if let Ok(with) = next.clone().with_token(range, chip(&path, mention, true)) {
            next = with;
            added.push(path);
        }
    }
    (next, added)
}

/// A model mention's chip (`model:claude/opus`), labelled with its slug.
pub(super) fn model_chip(text: &str) -> InlineToken {
    let label = super::menu::model_mention_parts(text).map_or(text, |(_, slug)| slug).to_owned();
    InlineToken::new(text.to_owned(), text.to_owned()).with_label(label)
}

/// `content` with every `model:<instance>/<slug>` outside a chip made a
/// chip (`menu::model_mention_ranges`).
pub(super) fn with_model_chips(content: &InputContent) -> InputContent {
    let text = content.text().to_string();
    let mut next = content.clone();
    for range in super::menu::model_mention_ranges(&text) {
        let overlaps = next.tokens().iter().any(|t| t.range().start < range.end && range.start < t.range().end);
        if overlaps {
            continue;
        }
        if let Ok(with) = next.clone().with_token(range.clone(), model_chip(&text[range])) {
            next = with;
        }
    }
    next
}

/// A skill's chip, as `Composer::insert_token` makes it: `written` is how
/// the agent reads it (`$name`, `/name`, `the /name skill`).
pub(super) fn skill_chip(name: &str, written: &str) -> InlineToken {
    InlineToken::new(format!("skill:{name}"), written.to_owned()).with_label(name.to_owned())
}

/// The skills written in `text` the ways `Composer::skill_text` writes
/// them, for `skills` the agent has: `$name` anywhere (Codex), `/name`
/// opening the message, and `the /name skill` (Claude Code). Byte ranges of
/// the whole written form, with the skill's name.
pub(super) fn skill_ranges(text: &str, skills: &[String]) -> Vec<(Range<usize>, String)> {
    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.');
    let mut out = Vec::new();
    for (at, sigil) in text.char_indices().filter(|(_, c)| matches!(c, '$' | '/')) {
        let at_word_start = text[..at].chars().next_back().is_none_or(|c| c.is_whitespace() || "([\"'".contains(c));
        if !at_word_start {
            continue;
        }
        let rest = &text[at + 1..];
        let len = rest.find(|c: char| !is_name(c)).unwrap_or(rest.len());
        // A sentence's closing punctuation is not part of the name.
        let name = rest[..len].trim_end_matches(['.', ':']);
        if name.is_empty() || !skills.iter().any(|s| s == name) {
            continue;
        }
        let end = at + 1 + name.len();
        match sigil {
            '$' => out.push((at..end, name.to_owned())),
            _ if at == 0 => out.push((at..end, name.to_owned())),
            _ if text[..at].ends_with("the ") && text[end..].starts_with(" skill") => {
                out.push((at - "the ".len()..end + " skill".len(), name.to_owned()))
            }
            _ => {}
        }
    }
    out
}

/// A sent message's text as an editor shows it again (a queued message
/// opened for editing): file, model and skill mentions as chips, and the
/// space that confirmed a chip ending the message put back (sending trims
/// it), so what is typed next goes after the chip, not against it.
pub(super) fn chip_content(text: &str, skills: &[String]) -> InputContent {
    let (content, _) = with_mention_chips(&InputContent::new(text.to_owned()));
    let mut content = with_model_chips(&content);
    for (range, name) in skill_ranges(text, skills) {
        let overlaps = content.tokens().iter().any(|t| t.range().start < range.end && range.start < t.range().end);
        if overlaps {
            continue;
        }
        if let Ok(with) = content.clone().with_token(range.clone(), skill_chip(&name, &text[range])) {
            content = with;
        }
    }
    restore_trailing_space(content)
}

/// `content` with a space after a chip that ends it.
fn restore_trailing_space(content: InputContent) -> InputContent {
    let len = content.text().len();
    if !content.tokens().iter().any(|t| t.range().end == len) {
        return content;
    }
    let mut spaced = InputContent::new(format!("{} ", content.text()));
    for span in content.tokens() {
        if let Ok(with) = spaced.clone().with_token(span.range(), span.token().clone()) {
            spaced = with;
        }
    }
    spaced
}

/// Whether a host search for `path` found it exactly.
pub(super) fn found(path: &str, matches: &[FileMatch]) -> bool {
    let wanted = path.trim_end_matches('/');
    matches.iter().any(|m| m.path.trim_end_matches('/') == wanted)
}

impl Composer {
    /// After a paste: mentions in the text become chips again, and each is
    /// looked up in this workspace.
    pub(super) fn chip_pasted_mentions(&mut self, cx: &mut Context<Self>) {
        let content = self.input.read(cx).content();
        let (next, added) = with_mention_chips(&content);
        let next = with_model_chips(&next);
        if added.is_empty() && next.tokens().len() == content.tokens().len() {
            return;
        }
        let _ = self.input.update(cx, |input, cx| input.set_tokens(next, cx));
        for path in added {
            self.resolve_mention(path, cx);
        }
    }

    /// Looks `path` up on the host; a miss turns its chips dashed.
    fn resolve_mention(&mut self, path: String, cx: &mut Context<Self>) {
        let thread = self.thread_id();
        let project = if thread.is_some() { None } else { self.project };
        if thread.is_none() && project.is_none() {
            return; // nowhere to look: leave it as written
        }
        let query = path.trim_end_matches('/').to_owned();
        let command = Command::SearchFiles { thread, project, query, limit: 20 };
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn(async move |this, cx| {
            let Ok(Reply::Files(matches)) = task.await else { return };
            if found(&path, &matches) {
                return;
            }
            let _ = this.update(cx, |this, cx| this.mark_missing(&path, cx));
        })
        .detach();
    }

    fn mark_missing(&mut self, path: &str, cx: &mut Context<Self>) {
        let content = self.input.read(cx).content();
        let resolved_id = mention_token(path, "").id().clone();
        let mut next = InputContent::new(content.text().clone());
        for span in content.tokens() {
            let token = if *span.token().id() == resolved_id {
                chip(path, span.token().text(), false)
            } else {
                span.token().clone()
            };
            if let Ok(with) = next.clone().with_token(span.range(), token) {
                next = with;
            }
        }
        let _ = self.input.update(cx, |input, cx| input.set_tokens(next, cx));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{MISSING, chip, chip_content, found, skill_ranges, with_mention_chips, with_model_chips};
    use gpui_kit::component::input::InputContent;
    use orbit_proto::FileMatch;

    #[test]
    fn pasted_mentions_become_chips_and_chips_stay() {
        let text = "Compare @src/a.rs and @\"docs/b c.md\"";
        let (content, added) = with_mention_chips(&InputContent::new(text));
        assert_eq!(added, vec!["src/a.rs", "docs/b c.md"]);
        assert_eq!(content.tokens().len(), 2);
        // Already chips: nothing new.
        let (again, added) = with_mention_chips(&content);
        assert!(added.is_empty());
        assert_eq!(again.tokens().len(), 2);
    }

    fn skills() -> Vec<String> {
        ["review", "pdf-tools"].map(String::from).to_vec()
    }

    fn found_skills(text: &str) -> Vec<(String, String)> {
        skill_ranges(text, &skills()).into_iter().map(|(r, n)| (text[r].to_owned(), n)).collect()
    }

    #[test]
    fn skills_are_found_the_ways_each_agent_writes_them() {
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(found_skills("/review the change"), vec![pair("/review", "review")]);
        assert_eq!(found_skills("Check it with the /review skill."), vec![pair("the /review skill", "review")]);
        assert_eq!(found_skills("Use $pdf-tools and $review."), vec![pair("$pdf-tools", "pdf-tools"), pair("$review", "review")]);
        assert!(found_skills("see /review later").is_empty(), "a bare /name mid-message is a path, not a skill");
        assert!(found_skills("$5 or $unknown or a/review").is_empty());
    }

    #[test]
    fn a_queued_message_reopens_with_its_last_skill_as_a_chip() {
        // Sending trimmed the space after the chip that ends it.
        let content = chip_content("Summarize @src/a.rs with $review", &skills());
        assert_eq!(content.text().as_ref(), "Summarize @src/a.rs with $review ", "the confirming space is back");
        let ids: Vec<&str> = content.tokens().iter().map(|t| t.token().id().as_ref()).collect();
        assert_eq!(ids, vec!["path:src/a.rs", "skill:review"]);
        // A message ending in text keeps its text as it was.
        let content = chip_content("/review this, please", &skills());
        assert_eq!(content.text().as_ref(), "/review this, please");
        assert_eq!(content.tokens().len(), 1);
        // A trailing model mention is a chip too, with its space.
        assert_eq!(chip_content("Ask model:codex/gpt-5.5", &[]).text().as_ref(), "Ask model:codex/gpt-5.5 ");
        assert_eq!(chip_content("no chips", &[]).text().as_ref(), "no chips");
    }

    #[test]
    fn model_mentions_become_chips_once() {
        let content = with_model_chips(&InputContent::new("Hand this to model:codex/gpt-5.5."));
        assert_eq!(content.tokens().len(), 1);
        assert_eq!(content.tokens()[0].token().label(), "gpt-5.5");
        assert_eq!(with_model_chips(&content).tokens().len(), 1);
    }

    #[test]
    fn a_path_found_exactly_resolves_and_a_miss_is_marked() {
        let m = |p: &str| FileMatch { path: p.into(), is_dir: p.ends_with('/') };
        assert!(found("src/a.rs", &[m("src/a.rs"), m("src/ab.rs")]));
        assert!(found("src/", &[m("src/")]));
        assert!(!found("src/a.rs", &[m("src/ab.rs")]), "a fuzzy neighbour is not the file");
        assert!(chip("x.rs", "@x.rs", false).id().starts_with(MISSING));
        assert!(!chip("x.rs", "@x.rs", true).id().starts_with(MISSING));
        assert_eq!(chip("src/x.rs", "@src/x.rs", false).label(), "x.rs");
    }
}
