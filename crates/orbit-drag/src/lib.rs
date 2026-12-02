//! Native file drags out of Orbit's window, where the toolkit has none.
//!
//! A file chip or a files-panel row drags inside the window as GPUI's own
//! drag. When the pointer leaves the window, GPUI hands that drag to the
//! system on macOS (an `NSDraggingSession`, copy only outside the app) and
//! on Wayland. Windows has no such session in the toolkit: this crate
//! starts one, an OLE drag through the shell ([`drag_files`]): the shell's
//! own data object for the files (what Explorer itself drags: `CF_HDROP`,
//! shell ID lists, file names) and its default drop source.
//!
//! A drop never moves the user's file: the drag offers copy and link only,
//! so a target on the same drive copies instead of moving.
//!
//! X11 (XDND) is not here: it needs the toolkit's own X connection, its
//! window and the pointer grab it holds during a drag.

use std::path::Path;

/// What the target did with the dropped files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Copied,
    Linked,
    /// Dropped nowhere, or the target refused.
    Cancelled,
}

/// OLE's `DROPEFFECT_COPY` and `DROPEFFECT_LINK`: what the drag allows.
/// `DROPEFFECT_MOVE` (2) is left out on purpose.
pub const ALLOWED_EFFECTS: u32 = 1 | 4;

/// Reads the effect a drop reports. A move is never allowed; were a
/// target to report one anyway, it counts as a copy (the source stays).
pub fn outcome(effect: u32) -> Outcome {
    if effect & 1 != 0 || effect & 2 != 0 {
        Outcome::Copied
    } else if effect & 4 != 0 {
        Outcome::Linked
    } else {
        Outcome::Cancelled
    }
}

/// Whether a pointer at (`x`, `y`) in window coordinates is outside a
/// window of `width` × `height`: where an in-window drag becomes the
/// system's.
pub fn outside(x: f32, y: f32, width: f32, height: f32) -> bool {
    x < 0. || y < 0. || x >= width || y >= height
}

/// The name the Windows shell parses for `path`: backslashes, and without
/// the `\\?\` prefix a canonical path carries (the shell refuses it).
/// `None` unless it is absolute on a drive (`C:\…`) or a share
/// (`\\server\share\…`).
pub fn shell_name(path: &str) -> Option<String> {
    let path = path.replace('/', "\\");
    let path = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path
    };
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    let share = path.starts_with(r"\\") && path[2..].split('\\').filter(|p| !p.is_empty()).count() >= 2;
    (drive || share).then_some(path)
}

/// Starts a native drag of `files` from the window `hwnd` and waits for
/// the drop (OLE's drag loop runs until the button is released). Call it
/// outside GPUI's event dispatch (from a spawned task): the loop pumps the
/// window's messages.
#[cfg(windows)]
pub fn drag_files(hwnd: isize, files: &[&Path]) -> Result<Outcome, String> {
    windows_drag::drag_files(hwnd, files)
}

/// Native drags out are the toolkit's on this platform (or not offered).
#[cfg(not(windows))]
pub fn drag_files(_hwnd: isize, _files: &[&Path]) -> Result<Outcome, String> {
    Err("Dragging files out is started by the toolkit on this system.".into())
}

#[cfg(windows)]
mod windows_drag {
    use std::path::Path;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{DROPEFFECT, IDropSource};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{BHID_DataObject, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop, SHParseDisplayName};
    use windows::core::PCWSTR;

    use super::{ALLOWED_EFFECTS, Outcome, outcome, shell_name};

    /// ID lists freed when dropped.
    struct IdLists(Vec<*mut ITEMIDLIST>);

    impl Drop for IdLists {
        fn drop(&mut self) {
            for pidl in self.0.drain(..) {
                // SAFETY: each came from SHParseDisplayName and is freed once.
                unsafe { ILFree(Some(pidl)) };
            }
        }
    }

    pub fn drag_files(hwnd: isize, files: &[&Path]) -> Result<Outcome, String> {
        if files.is_empty() {
            return Ok(Outcome::Cancelled);
        }
        let mut lists = IdLists(Vec::with_capacity(files.len()));
        for file in files {
            let name = shell_name(&file.to_string_lossy()).ok_or_else(|| format!("{} isn't a path on this computer.", file.display()))?;
            let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives
            // the call; `pidl` receives an ID list we free in `IdLists`.
            unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None) }
                .map_err(|e| format!("The shell can't find {name}: {e}"))?;
            lists.0.push(pidl);
        }
        let ids: Vec<*const ITEMIDLIST> = lists.0.iter().map(|p| p.cast_const()).collect();
        // SAFETY: the ID lists are valid for the calls; the shell copies them.
        let items = unsafe { SHCreateShellItemArrayFromIDLists(&ids) }.map_err(|e| e.to_string())?;
        // SAFETY: a valid shell item array; BHID_DataObject asks for the
        // shell's own data object for those items.
        let data: IDataObject = unsafe { items.BindToHandler(None, &BHID_DataObject) }.map_err(|e| e.to_string())?;
        // SAFETY: `hwnd` is this process's live window; with no drop source
        // the shell supplies its default one. OLE is initialized on GPUI's
        // UI thread (it registers the window as a drop target).
        let effect = unsafe { SHDoDragDrop(Some(HWND(hwnd as *mut core::ffi::c_void)), &data, None::<&IDropSource>, DROPEFFECT(ALLOWED_EFFECTS)) }
            .map_err(|e| e.to_string())?;
        Ok(outcome(effect.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_never_moves_the_file() {
        assert_eq!(ALLOWED_EFFECTS & 2, 0, "move is not offered");
        assert_eq!(outcome(1), Outcome::Copied);
        assert_eq!(outcome(4), Outcome::Linked);
        assert_eq!(outcome(1 | 4), Outcome::Copied);
        // A target that says it moved: the source stays, so it was a copy.
        assert_eq!(outcome(2), Outcome::Copied);
        assert_eq!(outcome(0), Outcome::Cancelled);
    }

    #[test]
    fn a_drag_leaves_the_window_past_any_edge() {
        assert!(!outside(0., 0., 800., 600.));
        assert!(!outside(799.5, 599., 800., 600.));
        assert!(outside(-1., 20., 800., 600.));
        assert!(outside(20., -0.5, 800., 600.));
        assert!(outside(800., 20., 800., 600.));
        assert!(outside(20., 600., 800., 600.));
    }

    #[test]
    fn the_shell_gets_plain_windows_paths() {
        assert_eq!(shell_name(r"C:\repo\src\main.rs").as_deref(), Some(r"C:\repo\src\main.rs"));
        assert_eq!(shell_name("C:/repo/src/main.rs").as_deref(), Some(r"C:\repo\src\main.rs"));
        assert_eq!(shell_name(r"\\?\C:\repo\a b.txt").as_deref(), Some(r"C:\repo\a b.txt"));
        assert_eq!(shell_name(r"\\?\UNC\server\share\a.txt").as_deref(), Some(r"\\server\share\a.txt"));
        assert_eq!(shell_name(r"\\server\share\a.txt").as_deref(), Some(r"\\server\share\a.txt"));
        // Relative, a bare drive, a lone server or a Unix path: not the shell's.
        assert_eq!(shell_name(r"src\main.rs"), None);
        assert_eq!(shell_name("C:"), None);
        assert_eq!(shell_name(r"\\server"), None);
        assert_eq!(shell_name("/home/me/a.txt"), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn elsewhere_the_toolkit_starts_the_drag() {
        let dir = tempfile::tempdir().unwrap();
        assert!(drag_files(0, &[dir.path()]).is_err());
    }
}
