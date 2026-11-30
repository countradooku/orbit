//! The window's keyboard regions, which F6 and Shift+F6 cycle: the sidebar,
//! the timeline, the composer, then each open side panel (files, the dock
//! with the terminal and runs, the preview browser). Hidden regions are
//! skipped, and each region remembers the control that last had focus in
//! it, so leaving and coming back lands where you were.
//!
//! The views say which regions they have ([`Target`]); this module only
//! decides where focus goes next.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::*;

/// A region of the window, in F6 order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Region {
    Sidebar,
    /// The main view when it is not a thread (Inbox, Pull requests, Usage).
    Main,
    Timeline,
    Composer,
    Files,
    Dock,
    Browser,
}

/// How a region is entered when it has no remembered control.
pub type Enter = Rc<dyn Fn(&mut Window, &mut App)>;

/// One region on screen: the handle its container tracks (focus anywhere
/// inside it counts as being in the region) and how to enter it the first
/// time.
#[derive(Clone)]
pub struct Target {
    pub region: Region,
    pub container: FocusHandle,
    pub enter: Enter,
}

impl Target {
    pub fn new(region: Region, container: FocusHandle, enter: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { region, container, enter: Rc::new(enter) }
    }

    /// A region entered by focusing its container itself.
    pub fn container(region: Region, container: FocusHandle) -> Self {
        let handle = container.clone();
        Self::new(region, container, move |window, cx| handle.focus(window, cx))
    }
}

/// The control each region last had focus on.
#[derive(Default)]
pub struct Memory(HashMap<Region, WeakFocusHandle>);

/// The index of the region after (`forward`) or before `current`, wrapping
/// around. From outside every region, forward starts at the first and
/// backward at the last.
pub fn step(len: usize, current: Option<usize>, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current, forward) {
        (Some(ix), true) => (ix + 1) % len,
        (Some(ix), false) => (ix + len - 1) % len,
        (None, true) => 0,
        (None, false) => len - 1,
    })
}

/// Moves focus to the next or previous of `targets` (in F6 order): back to
/// the control it last had there, else into the region's default.
pub fn cycle(targets: &[Target], forward: bool, memory: &mut Memory, window: &mut Window, cx: &mut App) {
    let current = targets.iter().position(|t| t.container.contains_focused(window, cx));
    if let (Some(ix), Some(focused)) = (current, window.focused(cx)) {
        memory.0.insert(targets[ix].region, focused.downgrade());
    }
    let Some(next) = step(targets.len(), current, forward) else { return };
    let target = &targets[next];
    let remembered = memory.0.get(&target.region).and_then(WeakFocusHandle::upgrade);
    match remembered.filter(|handle| target.container.contains(handle, window)) {
        Some(handle) => handle.focus(window, cx),
        // After the current update: the view that handles F6 is still
        // borrowed, and entering a region may read it.
        None => {
            let enter = target.enter.clone();
            window.defer(cx, move |window, cx| enter(window, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::step;

    #[test]
    fn f6_walks_the_regions_and_wraps() {
        assert_eq!(step(4, Some(0), true), Some(1));
        assert_eq!(step(4, Some(3), true), Some(0));
        assert_eq!(step(4, Some(0), false), Some(3));
        assert_eq!(step(4, Some(2), false), Some(1));
    }

    #[test]
    fn from_outside_every_region_f6_starts_at_an_end() {
        assert_eq!(step(3, None, true), Some(0));
        assert_eq!(step(3, None, false), Some(2));
        assert_eq!(step(0, None, true), None);
        assert_eq!(step(1, Some(0), true), Some(0));
    }
}
