//! What a sidebar thread card shows, line by line (Settings › Threads ›
//! Thread card).
//!
//! A card has three lines, Top, Middle and Bottom; items left in Hidden
//! don't show. Every item appears once, except spacers, which push what
//! follows them to the line's end. The title can't be hidden (a hidden
//! title goes back to the top line), and the status glyph always ends
//! the title's line. A line with nothing but spacers is left out, so every
//! card of a layout has the same height.
//!
//! The layout is kept per computer in `shell.json` as item names, with a
//! form after a colon (`branch:compact`). A layout equal to the default is
//! kept as nothing, so a later default reaches it; names the build doesn't
//! know are dropped, and items a stored layout never mentions (added later)
//! take their default line.

use serde::{Deserialize, Serialize};

/// The lines of a card, and the place for items that don't show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowLine {
    Top,
    Middle,
    Bottom,
    Hidden,
}

impl RowLine {
    pub const ALL: [RowLine; 4] = [RowLine::Top, RowLine::Middle, RowLine::Bottom, RowLine::Hidden];
    /// The lines that show.
    pub const SHOWN: [RowLine; 3] = [RowLine::Top, RowLine::Middle, RowLine::Bottom];

    pub fn label(self) -> &'static str {
        match self {
            RowLine::Top => "Top line",
            RowLine::Middle => "Middle line",
            RowLine::Bottom => "Bottom line",
            RowLine::Hidden => "Hidden",
        }
    }
}

/// One thing a card can show. Names are stored, so never rename one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowItem {
    Title,
    ProjectIcon,
    ProjectName,
    /// The computer the thread runs on.
    Host,
    /// The branch, and whether it has a worktree of its own.
    Branch,
    /// Agents running in its terminals.
    Terminals,
    PullRequest,
    Issues,
    /// The agent that runs it, as its logo.
    Provider,
    /// Subagents still working in the background.
    Subagents,
    /// How long ago it moved; the row's quick action on hover.
    Time,
    /// What it needs from you, or what it is doing ("Working · 4m").
    Status,
    Tags,
    Spacer,
}

impl RowItem {
    pub const ALL: [RowItem; 14] = [
        RowItem::Title,
        RowItem::ProjectIcon,
        RowItem::ProjectName,
        RowItem::Host,
        RowItem::Branch,
        RowItem::Terminals,
        RowItem::PullRequest,
        RowItem::Issues,
        RowItem::Provider,
        RowItem::Subagents,
        RowItem::Time,
        RowItem::Status,
        RowItem::Tags,
        RowItem::Spacer,
    ];

    pub fn name(self) -> &'static str {
        match self {
            RowItem::Title => "title",
            RowItem::ProjectIcon => "projectIcon",
            RowItem::ProjectName => "projectName",
            RowItem::Host => "host",
            RowItem::Branch => "branch",
            RowItem::Terminals => "terminals",
            RowItem::PullRequest => "pullRequest",
            RowItem::Issues => "issues",
            RowItem::Provider => "provider",
            RowItem::Subagents => "subagents",
            RowItem::Time => "time",
            RowItem::Status => "status",
            RowItem::Tags => "tags",
            RowItem::Spacer => "spacer",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RowItem::Title => "Thread title",
            RowItem::ProjectIcon => "Project icon",
            RowItem::ProjectName => "Project name",
            RowItem::Host => "Computer",
            RowItem::Branch => "Branch and worktree",
            RowItem::Terminals => "Running terminals",
            RowItem::PullRequest => "Pull request",
            RowItem::Issues => "Linked issues",
            RowItem::Provider => "Agent",
            RowItem::Subagents => "Running subagents",
            RowItem::Time => "Time and quick action",
            RowItem::Status => "Status",
            RowItem::Tags => "Tags",
            RowItem::Spacer => "Spacer",
        }
    }

    fn parse(name: &str) -> Option<RowItem> {
        RowItem::ALL.into_iter().find(|i| i.name() == name)
    }

    /// The looks an item can take, the default first; empty for items with
    /// one look.
    pub fn forms(self) -> &'static [RowForm] {
        match self {
            RowItem::Host | RowItem::Branch => &[RowForm::Wide, RowForm::Compact],
            RowItem::Title => &[RowForm::Truncate, RowForm::Wrap],
            _ => &[],
        }
    }
}

/// How an item with several looks is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowForm {
    /// Icon and name.
    Wide,
    /// Icon only; the name is in its tooltip.
    Compact,
    /// One line, cut short.
    Truncate,
    /// Up to two lines.
    Wrap,
}

impl RowForm {
    fn name(self) -> &'static str {
        match self {
            RowForm::Wide => "wide",
            RowForm::Compact => "compact",
            RowForm::Truncate => "truncate",
            RowForm::Wrap => "wrap",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RowForm::Wide => "Icon and name",
            RowForm::Compact => "Icon only",
            RowForm::Truncate => "One line",
            RowForm::Wrap => "Two lines",
        }
    }
}

/// An item placed on a line, with its look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowToken {
    pub item: RowItem,
    pub form: Option<RowForm>,
}

impl RowToken {
    fn parse(stored: &str) -> Option<RowToken> {
        let (name, form) = stored.split_once(':').map_or((stored, None), |(n, f)| (n, Some(f)));
        let item = RowItem::parse(name)?;
        let forms = item.forms();
        let form = forms.iter().copied().find(|f| Some(f.name()) == form).or_else(|| forms.first().copied());
        Some(RowToken { item, form })
    }

    fn stored(self) -> String {
        match self.form {
            Some(form) => format!("{}:{}", self.item.name(), form.name()),
            None => self.item.name().to_owned(),
        }
    }

    pub fn label(self) -> String {
        match self.form {
            Some(form) if self.item.forms().len() > 1 && Some(&form) != self.item.forms().first() => {
                format!("{} · {}", self.item.label(), form.label().to_lowercase())
            }
            _ => self.item.label().to_owned(),
        }
    }
}

/// The layout as `shell.json` keeps it: item names per line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredRowLayout {
    pub top: Vec<String>,
    pub middle: Vec<String>,
    pub bottom: Vec<String>,
    pub hidden: Vec<String>,
}

impl StoredRowLayout {
    fn line(&self, line: RowLine) -> &[String] {
        match line {
            RowLine::Top => &self.top,
            RowLine::Middle => &self.middle,
            RowLine::Bottom => &self.bottom,
            RowLine::Hidden => &self.hidden,
        }
    }

    pub fn is_empty(&self) -> bool {
        RowLine::ALL.iter().all(|l| self.line(*l).is_empty())
    }
}

/// Orbit's card, two lines: the title and its age, then the project, what
/// the thread needs and its links. The agent (named in the thread's own
/// header), computer and branch are hidden.
const DEFAULT: [(RowLine, &[&str]); 4] = [
    (RowLine::Top, &["title", "spacer", "time"]),
    (RowLine::Middle, &[]),
    (RowLine::Bottom, &["projectIcon", "projectName", "status", "pullRequest", "issues", "tags", "terminals", "subagents"]),
    (RowLine::Hidden, &["provider", "host", "branch"]),
];

/// A card's layout: the items of each line, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowLayout {
    pub top: Vec<RowToken>,
    pub middle: Vec<RowToken>,
    pub bottom: Vec<RowToken>,
    pub hidden: Vec<RowToken>,
}

impl Default for RowLayout {
    fn default() -> Self {
        RowLayout::resolve(&StoredRowLayout::default())
    }
}

impl RowLayout {
    /// The layout a stored one describes, with every item placed once.
    pub fn resolve(stored: &StoredRowLayout) -> RowLayout {
        let mut layout = RowLayout { top: Vec::new(), middle: Vec::new(), bottom: Vec::new(), hidden: Vec::new() };
        let mut placed: Vec<RowItem> = Vec::new();
        let mut place = |layout: &mut RowLayout, line: RowLine, token: RowToken| {
            if token.item == RowItem::Spacer {
                if line != RowLine::Hidden {
                    layout.line_mut(line).push(token);
                }
                return;
            }
            if placed.contains(&token.item) {
                return;
            }
            placed.push(token.item);
            // Every card needs its title: a hidden one goes to the top line.
            let line = if token.item == RowItem::Title && line == RowLine::Hidden { RowLine::Top } else { line };
            layout.line_mut(line).push(token);
        };
        let use_stored = !stored.is_empty();
        for line in RowLine::ALL {
            let names: Vec<String> = if use_stored { stored.line(line).to_vec() } else { default_line(line) };
            for name in names {
                if let Some(token) = RowToken::parse(&name) {
                    place(&mut layout, line, token);
                }
            }
        }
        // Items the stored layout never mentions take their default line.
        for line in RowLine::ALL {
            for name in default_line(line) {
                if let Some(token) = RowToken::parse(&name).filter(|t| t.item != RowItem::Spacer) {
                    place(&mut layout, line, token);
                }
            }
        }
        layout
    }

    pub fn line(&self, line: RowLine) -> &[RowToken] {
        match line {
            RowLine::Top => &self.top,
            RowLine::Middle => &self.middle,
            RowLine::Bottom => &self.bottom,
            RowLine::Hidden => &self.hidden,
        }
    }

    fn line_mut(&mut self, line: RowLine) -> &mut Vec<RowToken> {
        match line {
            RowLine::Top => &mut self.top,
            RowLine::Middle => &mut self.middle,
            RowLine::Bottom => &mut self.bottom,
            RowLine::Hidden => &mut self.hidden,
        }
    }

    /// How the layout is kept: nothing when it is the default.
    pub fn stored(&self) -> StoredRowLayout {
        if *self == RowLayout::default() {
            return StoredRowLayout::default();
        }
        let names = |line: RowLine| self.line(line).iter().map(|t| t.stored()).collect();
        StoredRowLayout { top: names(RowLine::Top), middle: names(RowLine::Middle), bottom: names(RowLine::Bottom), hidden: names(RowLine::Hidden) }
    }

    /// Where an item sits, by line and place.
    pub fn find(&self, item: RowItem) -> Option<(RowLine, usize)> {
        RowLine::ALL.into_iter().find_map(|line| self.line(line).iter().position(|t| t.item == item).map(|ix| (line, ix)))
    }

    /// Moves the token at `from` (line and place) to `to`, before the token
    /// now at that place (at the end past it). The title can't be hidden,
    /// and a spacer put into Hidden is removed.
    pub fn move_token(&mut self, from: (RowLine, usize), to: (RowLine, usize)) {
        let Some(token) = self.line(from.0).get(from.1).copied() else { return };
        if token.item == RowItem::Title && to.0 == RowLine::Hidden {
            return;
        }
        self.line_mut(from.0).remove(from.1);
        if token.item == RowItem::Spacer && to.0 == RowLine::Hidden {
            return;
        }
        // Removing it shifted the places after it on the same line.
        let at = if from.0 == to.0 && to.1 > from.1 { to.1 - 1 } else { to.1 };
        let line = self.line_mut(to.0);
        let at = at.min(line.len());
        line.insert(at, token);
    }

    /// Adds a spacer at the end of `line` (not Hidden).
    pub fn add_spacer(&mut self, line: RowLine) {
        if line != RowLine::Hidden {
            self.line_mut(line).push(RowToken { item: RowItem::Spacer, form: None });
        }
    }

    /// The token at `at` takes its next form (Icon and name → Icon only →
    /// back).
    pub fn cycle_form(&mut self, at: (RowLine, usize)) {
        let Some(token) = self.line_mut(at.0).get_mut(at.1) else { return };
        let forms = token.item.forms();
        if forms.len() < 2 {
            return;
        }
        let ix = forms.iter().position(|f| Some(*f) == token.form).unwrap_or(0);
        token.form = Some(forms[(ix + 1) % forms.len()]);
    }

    /// The lines a card draws: those with something besides spacers. With
    /// `project` false (the card is under its project's header) the
    /// project's icon and name are left out, and a line left with only the
    /// time gives it to the title's line.
    pub fn visible_lines(&self, project: bool) -> Vec<Vec<RowToken>> {
        let title_line = self.find(RowItem::Title).map_or(RowLine::Top, |(line, _)| line);
        let mut lines: Vec<(RowLine, Vec<RowToken>)> = RowLine::SHOWN
            .into_iter()
            .map(|line| {
                let tokens: Vec<RowToken> = self
                    .line(line)
                    .iter()
                    .copied()
                    .filter(|t| project || !matches!(t.item, RowItem::ProjectIcon | RowItem::ProjectName))
                    .collect();
                (line, tokens)
            })
            .collect();
        let mut orphan_time = None;
        for (line, tokens) in lines.iter_mut() {
            let only_time = tokens.iter().all(|t| matches!(t.item, RowItem::Spacer | RowItem::Time));
            if *line != title_line && only_time && tokens.iter().any(|t| t.item == RowItem::Time) {
                orphan_time = tokens.iter().copied().find(|t| t.item == RowItem::Time);
                tokens.clear();
            }
        }
        if let Some(time) = orphan_time
            && let Some((_, tokens)) = lines.iter_mut().find(|(l, _)| *l == title_line)
        {
            tokens.push(time);
        }
        lines.into_iter().map(|(_, t)| t).filter(|t| t.iter().any(|t| t.item != RowItem::Spacer)).collect()
    }

    /// Whether the title takes two lines.
    pub fn title_wraps(&self) -> bool {
        self.find(RowItem::Title).and_then(|(line, ix)| self.line(line)[ix].form) == Some(RowForm::Wrap)
    }
}

fn default_line(line: RowLine) -> Vec<String> {
    DEFAULT.iter().find(|(l, _)| *l == line).map(|(_, names)| names.iter().map(|n| (*n).to_owned()).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(tokens: &[RowToken]) -> Vec<RowItem> {
        tokens.iter().map(|t| t.item).collect()
    }

    /// The three-line card Orbit had before, as a layout someone kept.
    fn three_lines() -> StoredRowLayout {
        let names = |n: &[&str]| n.iter().map(|n| (*n).to_owned()).collect();
        StoredRowLayout {
            top: names(&["projectIcon", "projectName", "spacer", "time"]),
            middle: names(&["title"]),
            bottom: names(&["provider", "status", "pullRequest", "issues", "tags", "terminals", "subagents"]),
            hidden: names(&["host", "branch"]),
        }
    }

    #[test]
    fn the_default_is_orbits_two_line_card_and_is_stored_as_nothing() {
        let layout = RowLayout::default();
        assert_eq!(items(&layout.top), vec![RowItem::Title, RowItem::Spacer, RowItem::Time]);
        assert!(layout.middle.is_empty());
        assert_eq!(&items(&layout.bottom)[..3], &[RowItem::ProjectIcon, RowItem::ProjectName, RowItem::Status]);
        assert_eq!(items(&layout.hidden), vec![RowItem::Provider, RowItem::Host, RowItem::Branch], "the agent is named in the thread's header");
        assert_eq!(layout.top[0].form, Some(RowForm::Truncate), "the first form is the default");
        assert!(layout.stored().is_empty());
        assert_eq!(layout.visible_lines(true).len(), 2);
        assert_eq!(layout.visible_lines(false).len(), 2, "every card of a layout has the same height");
    }

    #[test]
    fn a_kept_layout_wins_over_the_default() {
        let layout = RowLayout::resolve(&three_lines());
        assert_eq!(items(&layout.middle), vec![RowItem::Title]);
        assert_eq!(layout.bottom[0].item, RowItem::Provider);
        assert_eq!(layout.visible_lines(true).len(), 3);
        assert!(!layout.stored().is_empty(), "kept as it is, not as nothing");
        assert_eq!(RowLayout::resolve(&layout.stored()), layout);
    }

    #[test]
    fn a_stored_layout_round_trips_and_unknown_names_are_dropped() {
        let mut layout = RowLayout::default();
        let (line, ix) = layout.find(RowItem::Branch).unwrap();
        layout.move_token((line, ix), (RowLine::Bottom, 0));
        layout.cycle_form((RowLine::Bottom, 0));
        let stored = layout.stored();
        assert_eq!(stored.bottom[0], "branch:compact");
        assert_eq!(RowLayout::resolve(&stored), layout);
        let odd = StoredRowLayout { middle: vec!["title:wrap".into(), "nonsense".into(), "title".into()], ..Default::default() };
        let resolved = RowLayout::resolve(&odd);
        assert_eq!(resolved.middle[0].item, RowItem::Title);
        assert_eq!(resolved.middle.iter().filter(|t| t.item == RowItem::Title).count(), 1, "once each, unknown names dropped");
        assert!(!resolved.top.iter().any(|t| t.item == RowItem::Title));
        assert!(resolved.title_wraps());
        assert!(resolved.find(RowItem::Time).is_some(), "items never mentioned take their default line");
    }

    #[test]
    fn the_title_cannot_be_hidden_and_hidden_spacers_go() {
        let mut layout = RowLayout::default();
        layout.move_token((RowLine::Top, 0), (RowLine::Hidden, 0));
        assert_eq!(layout.find(RowItem::Title), Some((RowLine::Top, 0)));
        layout.move_token((RowLine::Top, 1), (RowLine::Hidden, 0));
        assert!(!layout.top.iter().any(|t| t.item == RowItem::Spacer));
        assert!(!layout.hidden.iter().any(|t| t.item == RowItem::Spacer));
        let stored = StoredRowLayout { hidden: vec!["title".into()], ..Default::default() };
        assert_eq!(RowLayout::resolve(&stored).find(RowItem::Title).map(|(l, _)| l), Some(RowLine::Top));
    }

    #[test]
    fn moving_within_a_line_lands_before_the_target() {
        let mut layout = RowLayout::default();
        // Time (place 2) to the front of the top line.
        layout.move_token((RowLine::Top, 2), (RowLine::Top, 0));
        assert_eq!(layout.top[0].item, RowItem::Time);
        // The title (now place 1) to the end.
        layout.move_token((RowLine::Top, 1), (RowLine::Top, 3));
        assert_eq!(layout.top.last().unwrap().item, RowItem::Title);
    }

    #[test]
    fn under_a_project_header_cards_leave_out_their_project() {
        let lines = RowLayout::default().visible_lines(false);
        assert!(lines.iter().flatten().all(|t| !matches!(t.item, RowItem::ProjectIcon | RowItem::ProjectName)));
        assert_eq!(items(&lines[1])[0], RowItem::Status);
        // A line left with only the time gives it to the title's line.
        let lines = RowLayout::resolve(&three_lines()).visible_lines(false);
        assert_eq!(lines.len(), 2, "the top line had only the project and the time");
        assert_eq!(items(&lines[0]), vec![RowItem::Title, RowItem::Time]);
        // A line of spacers alone is left out.
        let mut layout = RowLayout::default();
        while layout.bottom.iter().any(|t| t.item != RowItem::Spacer) {
            layout.move_token((RowLine::Bottom, 0), (RowLine::Hidden, 0));
        }
        layout.add_spacer(RowLine::Bottom);
        assert_eq!(layout.visible_lines(true).len(), 1);
    }
}
