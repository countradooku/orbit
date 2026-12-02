//! Chips carried through the clipboard: cut or copy text holding file and
//! skill chips in one draft, paste it in another, and the chips come back as
//! chips rather than their text.
//!
//! The clipboard holds the plain text (what any other app reads) with the
//! chips' places beside it as metadata. On paste each chip is rebuilt for the
//! draft it lands in and checked again: a file is looked up in this draft's
//! project, a skill among this agent's skills, and a skill's text is written
//! the way this agent reads it. A chip that does not resolve here stays,
//! drawn dashed, so it can be seen and fixed before sending. `@` mentions in
//! text pasted from elsewhere become chips when their file is found.

use std::collections::HashSet;
use std::ops::Range;

use gpui_kit::component::input::{Copy, Cut, InlineToken};
use gpui_kit::*;
use orbit_proto::*;
use serde::{Deserialize, Serialize};

use super::{Composer, menu, mention_token, trigger};

/// A chip's place in copied text: byte offsets into it, its token id and
/// label.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CopiedChip {
    pub start: usize,
    pub end: usize,
    pub id: String,
    pub label: String,
}

/// The clipboard metadata Orbit writes beside copied draft text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CopiedChips {
    pub orbit_chips: Vec<CopiedChip>,
}

/// What a chip refers to, from its token id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ChipRef {
    Path(String),
    Skill(String),
}

impl ChipRef {
    pub fn parse(id: &str) -> Option<Self> {
        if let Some(path) = id.strip_prefix("path:") {
            Some(ChipRef::Path(path.to_owned()))
        } else {
            id.strip_prefix("skill:").map(|name| ChipRef::Skill(name.to_owned()))
        }
    }
}

/// The chips wholly inside `selection` of `text`, placed relative to the
/// selected text. `None` when the selection holds none.
pub(super) fn copy_fragment<'a>(
    text: &str,
    selection: Range<usize>,
    tokens: impl IntoIterator<Item = (Range<usize>, &'a str, &'a str)>,
) -> Option<(String, CopiedChips)> {
    let selected = text.get(selection.clone())?;
    let chips: Vec<CopiedChip> = tokens
        .into_iter()
        .filter(|(range, _, _)| selection.start <= range.start && range.end <= selection.end)
        .map(|(range, id, label)| CopiedChip {
            start: range.start - selection.start,
            end: range.end - selection.start,
            id: id.to_owned(),
            label: label.to_owned(),
        })
        .collect();
    (!chips.is_empty()).then(|| (selected.to_owned(), CopiedChips { orbit_chips: chips }))
}

/// A chip rebuilt for the draft it is pasted into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PastedChip {
    /// Byte range in the rebuilt text.
    pub range: Range<usize>,
    pub id: String,
    pub label: String,
    pub reference: ChipRef,
}

/// Rebuilds copied text for this draft: skill chips are rewritten by
/// `skill_text` (name, whether the chip opens the message), everything else
/// is kept. `at_start` says the paste lands at the very start of the
/// message. Metadata that does not fit the text is ignored (`None`).
pub(super) fn rebuild(
    text: &str,
    copied: &CopiedChips,
    at_start: bool,
    skill_text: impl Fn(&str, bool) -> String,
) -> Option<(String, Vec<PastedChip>)> {
    let mut chips = copied.orbit_chips.clone();
    chips.sort_by_key(|c| c.start);
    let mut out = String::with_capacity(text.len());
    let mut placed = Vec::new();
    let mut cursor = 0;
    for chip in chips {
        let fits = chip.start >= cursor
            && chip.start < chip.end
            && text.is_char_boundary(chip.start)
            && text.get(..chip.end).is_some();
        if !fits {
            return None;
        }
        let Some(reference) = ChipRef::parse(&chip.id) else { continue };
        out.push_str(&text[cursor..chip.start]);
        let chip_text = match &reference {
            ChipRef::Skill(name) => skill_text(name, at_start && out.is_empty()),
            ChipRef::Path(_) => text[chip.start..chip.end].to_owned(),
        };
        let start = out.len();
        out.push_str(&chip_text);
        placed.push(PastedChip { range: start..out.len(), id: chip.id, label: chip.label, reference });
        cursor = chip.end;
    }
    out.push_str(&text[cursor..]);
    Some((out, placed))
}

/// Whether a file search's results hold `path` itself.
pub(super) fn found(path: &str, files: &[FileMatch]) -> bool {
    let wanted = path.trim_end_matches('/');
    files.iter().any(|f| f.path.trim_end_matches('/') == wanted)
}

/// Paste text the way the input would: no byte order mark, `\n` lines.
fn normalize(text: &str) -> String {
    text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n")
}

impl Composer {
    /// Copy with the selected chips' places beside the text.
    pub(super) fn on_copy(&mut self, _: &Copy, window: &mut Window, cx: &mut Context<Self>) {
        if !self.copy_chips(window, cx) {
            cx.propagate();
        }
    }

    /// Cut: copy with the chips, then remove the selection.
    pub(super) fn on_cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.copy_chips(window, cx) {
            cx.propagate();
            return;
        }
        self.input.update(cx, |input, cx| input.replace("", window, cx));
        self.on_text_changed(cx);
    }

    /// Writes the selection and its chips to the clipboard. False when the
    /// selection holds no chip (the input copies it as plain text).
    fn copy_chips(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if !self.input_focused(window, cx) {
            return false;
        }
        let input = self.input.read(cx);
        let text = input.value();
        let tokens: Vec<(Range<usize>, SharedString, SharedString)> =
            input.tokens().iter().map(|t| (t.range(), t.token().id().clone(), t.token().label().clone())).collect();
        let tokens = tokens.iter().map(|(r, id, label)| (r.clone(), id.as_ref(), label.as_ref()));
        let Some((selected, chips)) = copy_fragment(&text, input.selected_range(), tokens) else { return false };
        cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(selected, chips));
        true
    }

    /// A text paste: chips from another draft come back as chips, `@`
    /// mentions of files found here become chips. False leaves an ordinary
    /// paste to the input.
    pub(super) fn paste_text(&mut self, entry: &ClipboardString, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = normalize(entry.text());
        if text.is_empty() {
            return false;
        }
        if let Some(copied) = entry.metadata_json::<CopiedChips>() {
            let at_start = self.input.read(cx).selected_range().start == 0;
            let rebuilt = rebuild(&text, &copied, at_start, |name, start| self.skill_text(name, start));
            if let Some((text, chips)) = rebuilt {
                self.insert_with_chips(&text, chips, window, cx);
                return true;
            }
        }
        if trigger::mention_ranges(&text).is_empty() {
            return false;
        }
        // Plain text: inserted as is; its mentions become chips once found.
        let start = self.input.read(cx).selected_range().start;
        self.input.update(cx, |input, cx| input.replace(text.clone(), window, cx));
        self.on_text_changed(cx);
        let mentions: Vec<PastedChip> = trigger::mention_ranges(&text)
            .into_iter()
            .map(|range| {
                let mention = &text[range.clone()];
                let token = mention_token(trigger::mention_path(mention), mention);
                let path = trigger::mention_path(mention).to_owned();
                PastedChip {
                    range: start + range.start..start + range.end,
                    id: token.id().to_string(),
                    label: token.label().to_string(),
                    reference: ChipRef::Path(path),
                }
            })
            .collect();
        self.resolve_chips(mentions, false, cx);
        true
    }

    /// Replaces the selection with `text` and makes `chips` (placed in it)
    /// chips at once; then checks they resolve here.
    fn insert_with_chips(&mut self, text: &str, chips: Vec<PastedChip>, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.input.read(cx).selected_range().start;
        self.input.update(cx, |input, cx| input.replace(text.to_owned(), window, cx));
        let placed: Vec<PastedChip> = chips
            .into_iter()
            .map(|c| PastedChip { range: start + c.range.start..start + c.range.end, ..c })
            .collect();
        for chip in &placed {
            self.make_chip(chip, &text[chip.range.start - start..chip.range.end - start], window, cx);
        }
        self.on_text_changed(cx);
        self.resolve_chips(placed, true, cx);
    }

    fn make_chip(&mut self, chip: &PastedChip, chip_text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let token = InlineToken::new(chip.id.clone(), chip_text.to_owned()).with_label(chip.label.clone());
        self.input.update(cx, |input, cx| {
            let caret = input.selected_range();
            if input.replace_range_with_token(chip.range.clone(), token, window, cx).is_ok() {
                input.set_selected_range(caret, cx);
            }
        });
    }

    /// Checks pasted chips against this draft: skills among the agent's,
    /// files in the project (one search each). `already_chips`: they are
    /// chips now and those not found are drawn dashed; otherwise (plain
    /// mentions) those found become chips and the rest stay text.
    fn resolve_chips(&mut self, chips: Vec<PastedChip>, already_chips: bool, cx: &mut Context<Self>) {
        let skills: HashSet<String> = self
            .app
            .read(cx)
            .state()
            .provider_for(&self.config)
            .map(|p| p.slash_commands.iter().map(|c| c.name.clone()).collect())
            .unwrap_or_default();
        let mut searches = Vec::new();
        for chip in chips {
            match &chip.reference {
                ChipRef::Skill(name) => self.mark_chip(&chip.id, skills.contains(name)),
                ChipRef::Path(path) => {
                    let thread = self.thread_id();
                    let project = if thread.is_some() { None } else { self.project };
                    if thread.is_none() && project.is_none() {
                        // No project to look in: nothing can be confirmed.
                        if already_chips {
                            self.mark_chip(&chip.id, false);
                        }
                        continue;
                    }
                    let query = path.trim_end_matches('/').to_owned();
                    let command = Command::SearchFiles { thread, project, query, limit: menu::MAX_ROWS as u32 };
                    searches.push((chip.clone(), self.app.update(cx, |app, cx| app.call(command, cx))));
                }
            }
        }
        cx.notify();
        for (chip, task) in searches {
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    let ChipRef::Path(path) = &chip.reference else { return };
                    let resolved = matches!(&result, Ok(Reply::Files(files)) if found(path, files));
                    if already_chips {
                        this.mark_chip(&chip.id, resolved);
                    } else if resolved {
                        this.chip_found_mention(&chip, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// A plain `@` mention whose file was found becomes a chip, if the text
    /// there is still that mention.
    fn chip_found_mention(&mut self, chip: &PastedChip, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let text = input.value();
        let Some(mention) = text.get(chip.range.clone()) else { return };
        if trigger::mention_path(mention) != chip.label_path()
            || input.tokens().iter().any(|t| t.range().start < chip.range.end && chip.range.start < t.range().end)
        {
            return;
        }
        let mut content = input.content();
        let token = InlineToken::new(chip.id.clone(), mention.to_owned()).with_label(chip.label.clone());
        if let Ok(next) = content.clone().with_token(chip.range.clone(), token) {
            content = next;
            self.input.update(cx, |input, cx| {
                let _ = input.set_tokens(content, cx);
            });
        }
    }

    fn mark_chip(&mut self, id: &str, resolved: bool) {
        if resolved {
            self.unresolved_chips.remove(id);
        } else {
            self.unresolved_chips.insert(SharedString::from(id.to_owned()));
        }
    }
}

impl PastedChip {
    /// The path a mention chip stands for.
    fn label_path(&self) -> &str {
        match &self.reference {
            ChipRef::Path(path) => path,
            ChipRef::Skill(name) => name,
        }
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would bring in `gpui_kit::test` in place of `#[test]`.
    use super::{ChipRef, CopiedChip, CopiedChips, copy_fragment, found, normalize, rebuild};
    use orbit_proto::FileMatch;

    fn skill(name: &str, at_start: bool) -> String {
        if at_start { format!("/{name}") } else { format!("the /{name} skill") }
    }

    #[test]
    fn a_copy_carries_the_chips_inside_the_selection() {
        let text = "see @src/a.rs and $review now";
        let tokens = [(4..13, "path:src/a.rs", "a.rs"), (18..25, "skill:review", "review")];
        let (selected, chips) = copy_fragment(text, 4..25, tokens.iter().cloned()).unwrap();
        assert_eq!(selected, "@src/a.rs and $review");
        assert_eq!(chips.orbit_chips[0], CopiedChip { start: 0, end: 9, id: "path:src/a.rs".into(), label: "a.rs".into() });
        assert_eq!((chips.orbit_chips[1].start, chips.orbit_chips[1].end), (14, 21));
        // A chip cut in half is not carried; none at all leaves a plain copy.
        assert_eq!(copy_fragment(text, 6..25, tokens.iter().cloned()).unwrap().1.orbit_chips.len(), 1);
        assert!(copy_fragment(text, 0..3, tokens.iter().cloned()).is_none());
        assert!(copy_fragment(text, 0..99, tokens.iter().cloned()).is_none(), "out of range");
    }

    #[test]
    fn a_paste_rewrites_skills_for_this_agent_and_keeps_files() {
        let copied = CopiedChips {
            orbit_chips: vec![
                CopiedChip { start: 0, end: 7, id: "skill:review".into(), label: "review".into() },
                CopiedChip { start: 11, end: 20, id: "path:src/a.rs".into(), label: "a.rs".into() },
            ],
        };
        let (text, chips) = rebuild("$review on @src/a.rs.", &copied, true, skill).unwrap();
        assert_eq!(text, "/review on @src/a.rs.");
        assert_eq!(&text[chips[0].range.clone()], "/review");
        assert_eq!(&text[chips[1].range.clone()], "@src/a.rs");
        assert_eq!(chips[1].reference, ChipRef::Path("src/a.rs".into()));
        // Mid-message, Claude names the skill in a sentence.
        let (text, chips) = rebuild("$review on @src/a.rs.", &copied, false, skill).unwrap();
        assert_eq!(text, "the /review skill on @src/a.rs.");
        assert_eq!(&text[chips[1].range.clone()], "@src/a.rs");
    }

    #[test]
    fn metadata_that_does_not_fit_is_ignored() {
        let wrong = CopiedChips { orbit_chips: vec![CopiedChip { start: 2, end: 40, id: "path:x".into(), label: "x".into() }] };
        assert!(rebuild("short", &wrong, false, skill).is_none());
        let split = CopiedChips { orbit_chips: vec![CopiedChip { start: 1, end: 2, id: "path:é".into(), label: "é".into() }] };
        assert!(rebuild("aé", &split, false, skill).is_none(), "not a char boundary");
        let unknown = CopiedChips { orbit_chips: vec![CopiedChip { start: 0, end: 2, id: "other:x".into(), label: "x".into() }] };
        assert_eq!(rebuild("ab", &unknown, false, skill), Some(("ab".to_owned(), Vec::new())));
    }

    #[test]
    fn a_file_is_found_only_by_its_own_path() {
        let files = vec![
            FileMatch { path: "src/a.rs".into(), is_dir: false },
            FileMatch { path: "src/".into(), is_dir: true },
        ];
        assert!(found("src/a.rs", &files));
        assert!(found("src/", &files));
        assert!(!found("src/a", &files));
        assert_eq!(normalize("\u{feff}a\r\nb\rc"), "a\nb\nc");
    }
}
