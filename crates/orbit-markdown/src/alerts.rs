//! Callouts: GitHub alerts (`> [!NOTE]`) and Claude's `★ Insight` blocks,
//! which [`crate::prepare`] turns into a `> [!insight]` blockquote.

/// A callout's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Alert {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
    Insight,
}

impl Alert {
    /// Every kind, in the order GitHub documents them, then Insight.
    pub const ALL: [Alert; 6] = [Alert::Note, Alert::Tip, Alert::Important, Alert::Warning, Alert::Caution, Alert::Insight];

    /// The marker's name, lowercase (`[!note]` matches any case).
    pub fn name(self) -> &'static str {
        match self {
            Alert::Note => "note",
            Alert::Tip => "tip",
            Alert::Important => "important",
            Alert::Warning => "warning",
            Alert::Caution => "caution",
            Alert::Insight => "insight",
        }
    }

    /// The label the callout shows.
    pub fn label(self) -> &'static str {
        match self {
            Alert::Note => "Note",
            Alert::Tip => "Tip",
            Alert::Important => "Important",
            Alert::Warning => "Warning",
            Alert::Caution => "Caution",
            Alert::Insight => "Insight",
        }
    }

    /// The kind a marker names, ignoring case.
    pub fn parse(name: &str) -> Option<Alert> {
        Alert::ALL.into_iter().find(|a| a.name().eq_ignore_ascii_case(name))
    }
}

#[cfg(test)]
mod tests {
    use super::Alert;

    #[test]
    fn markers_match_any_case() {
        assert_eq!(Alert::parse("WARNING"), Some(Alert::Warning));
        assert_eq!(Alert::parse("Tip"), Some(Alert::Tip));
        assert_eq!(Alert::parse("danger"), None);
    }
}
