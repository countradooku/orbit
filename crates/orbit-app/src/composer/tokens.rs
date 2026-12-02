//! Mention chips that travel by clipboard: text cut or copied from one
//! composer and pasted into another (or into the same one) gets its `@`
//! mentions back as chips, and each is looked up again in this composer's
//! workspace. One the workspace doesn't have stays a chip, drawn dashed in
//! the warning color, so a path that won't resolve here is seen before the
//! message goes.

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
    use super::{MISSING, chip, found, with_mention_chips, with_model_chips};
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
