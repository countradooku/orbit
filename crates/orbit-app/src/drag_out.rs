//! Files dragged out of the window, to Finder, Explorer or another app.
//!
//! A file chip (a file link in a reply or a sent message) and a row of the
//! files panel drag as a [`DraggedPath`]: inside the window it drops on the
//! composer as a mention. Past the window's edge the drag becomes the
//! system's, carrying the file itself:
//!
//! * macOS: GPUI hands the drag to an `NSDraggingSession`, given the file
//!   ([`StatefulInteractiveElement::external_drag_payload`]); outside the
//!   app it offers a copy only, and a drop back on Orbit's own window
//!   becomes the in-window drag again.
//! * Windows: GPUI has no such session, so Orbit starts an OLE drag of its
//!   own ([`orbit_drag::drag_files`]), copy or link only.
//! * Linux: not offered. GPUI's Wayland session also offers a move, which
//!   would let a file manager take the file out of the project; X11 has no
//!   session in the toolkit.
//!
//! Only a file on this computer drags out: the thread's host is this one
//! and the file exists ([`local_file`]). Anything else drags in the window
//! only.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::*;

use crate::files::{DragPreview, DraggedPath};

/// Whether a drag past the window's edge becomes the system's here.
pub(crate) const DRAGS_OUT: bool = cfg!(any(target_os = "macos", windows));

/// The file a drag out offers the system, and whether it is a folder:
/// absolute, and on this computer now.
pub(crate) fn local_file(path: &Path) -> Option<(PathBuf, bool)> {
    if !path.is_absolute() {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    Some((path.to_owned(), meta.is_dir()))
}

/// What GPUI gives the system for `file`.
pub(crate) fn payload(file: (PathBuf, bool)) -> ExternalDragPayload {
    ExternalDragPayload::Files(FileDragPaths::new([file]))
}

/// Makes `el` drag `drag` within the window, and out of it as the file
/// `local` names at that moment (`None`: in the window only).
pub(crate) fn file_drag<E: StatefulInteractiveElement>(
    el: E,
    drag: DraggedPath,
    local: impl Fn(&App) -> Option<PathBuf> + 'static,
) -> E {
    let el = el.on_drag(drag, |drag: &DraggedPath, _, _, cx| cx.new(|_| DragPreview(drag.clone())));
    if !DRAGS_OUT {
        return el;
    }
    let local = Rc::new(local);
    #[cfg(windows)]
    let el = {
        let local = local.clone();
        el.on_drag_move::<DraggedPath>(move |event, window, cx| windows::drag_move(event, &*local, window, cx))
    };
    el.external_drag_payload(move |_: &DraggedPath, _, cx| local(cx).and_then(|path| local_file(&path)).map(payload))
}

/// Windows: GPUI keeps the drag in the window, so once the pointer leaves
/// it the in-window drag ends and an OLE drag of the file starts.
#[cfg(windows)]
mod windows {
    use std::path::PathBuf;

    use gpui_kit::*;

    use crate::files::DraggedPath;

    pub(super) fn drag_move(event: &DragMoveEvent<DraggedPath>, local: &dyn Fn(&App) -> Option<PathBuf>, window: &mut Window, cx: &mut App) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let (position, size) = (event.event.position, window.viewport_size());
        let out = orbit_drag::outside(f32::from(position.x), f32::from(position.y), f32::from(size.width), f32::from(size.height));
        if !out || event.event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let Some((path, _)) = local(cx).and_then(|path| super::local_file(&path)) else { return };
        let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
        let hwnd = handle.hwnd.get();
        // Only one listener starts it: the others find no drag.
        cx.stop_active_drag(window);
        // OLE's drag loop pumps the window's messages: run it outside
        // GPUI's event dispatch.
        cx.spawn(async move |_| {
            if let Err(error) = orbit_drag::drag_files(hwnd, &[path.as_path()]) {
                log::warn!("dragging {} out failed: {error}", path.display());
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use gpui_kit::{
        AppContext as _, Bounds, Context, ExternalDragPayload, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
        Render, Styled as _, TestAppContext, Window, WindowBounds, WindowOptions, div, point, px, size,
    };

    use super::{file_drag, local_file, payload};
    use crate::files::DraggedPath;

    #[test]
    fn only_a_file_on_this_computer_drags_out() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.md");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(local_file(&file), Some((file.clone(), false)));
        assert_eq!(local_file(dir.path()), Some((dir.path().to_owned(), true)));
        assert_eq!(local_file(&dir.path().join("gone.md")), None, "a file only the host has");
        assert_eq!(local_file(Path::new("src/main.rs")), None, "relative to a folder it doesn't know");
        let ExternalDragPayload::Files(paths) = payload((file.clone(), false));
        assert_eq!(paths.entries(), &[(file, false)]);
    }

    /// A file chip on one side, a drop target (as the composer is) on the
    /// other.
    struct Board {
        file: PathBuf,
        dropped: Rc<std::cell::RefCell<Vec<String>>>,
    }

    impl Render for Board {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let file = self.file.clone();
            let dropped = self.dropped.clone();
            div()
                .size_full()
                .flex()
                .child(file_drag(
                    div().id("chip").w(px(100.)).h(px(40.)),
                    DraggedPath { path: "notes.md".into(), is_dir: false },
                    move |_| Some(file.clone()),
                ))
                .child(
                    div()
                        .id("composer")
                        .w(px(200.))
                        .h(px(200.))
                        .on_drop(move |drag: &DraggedPath, _, _| dropped.borrow_mut().push(drag.path.clone())),
                )
        }
    }

    #[gpui_kit::test]
    fn a_file_chip_drags_in_the_window_and_comes_back_from_outside(cx: &mut TestAppContext) {
        use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.md");
        std::fs::write(&file, "x").unwrap();
        let dropped = Rc::new(std::cell::RefCell::new(Vec::new()));
        let window = cx.update(|cx| {
            let (file, dropped) = (file.clone(), dropped.clone());
            cx.open_window(
                WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds::new(Default::default(), size(px(400.), px(300.))))), ..Default::default() },
                move |_, cx| cx.new(|_| Board { file, dropped }),
            )
            .unwrap()
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.pointer_down(point(px(20.), px(20.)), MouseButton::Left, cx);
            window.pointer_move(point(px(40.), px(20.)), Some(MouseButton::Left), cx);
        })
        .unwrap();
        assert!(cx.update(|cx| cx.has_active_drag()), "the chip drags");
        // Past the edge and back: where the system can't take the drag, it
        // stays the window's.
        cx.update_window(window.into(), |_, window, cx| {
            window.pointer_move(point(px(-5.), px(20.)), Some(MouseButton::Left), cx);
            window.pointer_move(point(px(150.), px(50.)), Some(MouseButton::Left), cx);
            window.pointer_up(point(px(150.), px(50.)), MouseButton::Left, cx);
        })
        .unwrap();
        assert_eq!(*dropped.borrow(), vec!["notes.md".to_owned()], "dropped on the composer as a mention");
    }
}
