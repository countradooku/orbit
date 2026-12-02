//! Back and forward through the places the window showed: threads, the
//! Inbox, Fleet, Settings and the other pages, like a browser's history.
//! `alt-left` / `alt-right` and `mod-[` / `mod-]` walk it, and the
//! sidebar's arrows.

/// The visited places before and after the current one.
#[derive(Clone, Debug)]
pub struct NavHistory<R> {
    back: Vec<R>,
    forward: Vec<R>,
    /// The next visit is a step back or forward, already recorded.
    traveling: bool,
}

impl<R> Default for NavHistory<R> {
    fn default() -> Self {
        Self { back: Vec::new(), forward: Vec::new(), traveling: false }
    }
}

/// How far back the history reaches.
const DEPTH: usize = 100;

impl<R: Clone + PartialEq> NavHistory<R> {
    /// The window went from `from` to `to` by itself (not by back or
    /// forward): `from` becomes the place to go back to, and the way
    /// forward is gone.
    pub fn visit(&mut self, from: &R, to: &R) {
        if std::mem::take(&mut self.traveling) || from == to {
            return;
        }
        if self.back.last() != Some(from) {
            self.back.push(from.clone());
        }
        if self.back.len() > DEPTH {
            self.back.remove(0);
        }
        self.forward.clear();
    }

    /// The place to go back to from `current`, skipping those `exists`
    /// rejects (a deleted thread); `current` becomes the way forward.
    pub fn back(&mut self, current: &R, exists: impl Fn(&R) -> bool) -> Option<R> {
        while let Some(place) = self.back.pop() {
            if exists(&place) && place != *current {
                self.forward.push(current.clone());
                self.traveling = true;
                return Some(place);
            }
        }
        None
    }

    /// The place to go forward to from `current`.
    pub fn forward(&mut self, current: &R, exists: impl Fn(&R) -> bool) -> Option<R> {
        while let Some(place) = self.forward.pop() {
            if exists(&place) && place != *current {
                self.back.push(current.clone());
                self.traveling = true;
                return Some(place);
            }
        }
        None
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::NavHistory;

    #[test]
    fn back_and_forward_walk_the_places_visited() {
        let mut h = NavHistory::default();
        h.visit(&"home", &"a");
        h.visit(&"a", &"b");
        h.visit(&"b", &"inbox");
        assert_eq!(h.back(&"inbox", |_| true), Some("b"));
        h.visit(&"inbox", &"b"); // the window goes there: not a new visit
        assert_eq!(h.back(&"b", |_| true), Some("a"));
        h.visit(&"b", &"a");
        assert_eq!(h.forward(&"a", |_| true), Some("b"));
        h.visit(&"a", &"b");
        assert!(h.can_go_forward());
        // Going somewhere new drops the way forward.
        h.visit(&"b", &"c");
        assert!(!h.can_go_forward());
        assert_eq!(h.back(&"c", |_| true), Some("b"));
        h.visit(&"c", &"b");
        assert_eq!(h.back(&"b", |_| true), Some("a"));
    }

    #[test]
    fn places_that_are_gone_are_skipped() {
        let mut h = NavHistory::default();
        h.visit(&"home", &"deleted");
        h.visit(&"deleted", &"b");
        assert_eq!(h.back(&"b", |p| *p != "deleted"), Some("home"));
        assert!(!h.can_go_back());
        assert_eq!(h.back(&"home", |_| true), None);
    }
}
