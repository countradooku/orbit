//! The number of threads that need you, on Orbit's dock or taskbar icon,
//! while the window is in the background (the workspace clears it when the
//! window comes to the front).
//!
//! * **Linux:** the `com.canonical.Unity.LauncherEntry` D-Bus signal, which
//!   KDE Plasma's task manager, Ubuntu's dock, Dash to Dock and Plank show.
//!   It names the desktop entry `dev.orbit.Orbit.desktop` (the window's
//!   app_id). The signal is sent from a connection that stays open, since
//!   docks drop a badge whose sender has left the bus.
//! * **macOS:** the dock tile's badge label (`NSDockTile`), set on the main
//!   thread.
//! * **Windows:** an overlay icon on the taskbar button (`ITaskbarList3::
//!   SetOverlayIcon`): a red disc with the count (9+ past nine), drawn here
//!   ([`overlay_pixels`]), with "3 need you" for screen readers.
//!
//! The macOS and Windows code is only compiled on those systems.

/// Shows `count` on the icon of `window`'s app; 0 hides the badge. Cheap to
/// call often: only a change is sent.
pub fn show(count: usize, window: &gpui_kit::Window) {
    imp::show(count, window);
}

/// The side of the Windows overlay icon, in pixels (a small icon at 96 dpi).
#[cfg_attr(not(windows), allow(dead_code))]
const OVERLAY: usize = 16;

/// The Windows overlay icon for `count`: `OVERLAY`² pixels, row by row from
/// the top, as `0xAARRGGBB`: a red disc, white digits in a 3×5 pixel font,
/// clear around it.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn overlay_pixels(count: usize) -> Vec<u32> {
    // Rows of three bits, top first, for 0–9 and +.
    const GLYPHS: [[u8; 5]; 11] = [
        [0b111, 0b101, 0b101, 0b101, 0b111],
        [0b010, 0b110, 0b010, 0b010, 0b111],
        [0b111, 0b001, 0b111, 0b100, 0b111],
        [0b111, 0b001, 0b111, 0b001, 0b111],
        [0b101, 0b101, 0b111, 0b001, 0b001],
        [0b111, 0b100, 0b111, 0b001, 0b111],
        [0b111, 0b100, 0b111, 0b101, 0b111],
        [0b111, 0b001, 0b010, 0b010, 0b010],
        [0b111, 0b101, 0b111, 0b101, 0b111],
        [0b111, 0b101, 0b111, 0b001, 0b111],
        [0b000, 0b010, 0b111, 0b010, 0b000],
    ];
    const RED: u32 = 0xFFD9_2D20;
    const WHITE: u32 = 0xFFFF_FFFF;
    let mut pixels = vec![0u32; OVERLAY * OVERLAY];
    let center = (OVERLAY as f32 - 1.) / 2.;
    for y in 0..OVERLAY {
        for x in 0..OVERLAY {
            let (dx, dy) = (x as f32 - center, y as f32 - center);
            if dx * dx + dy * dy <= (OVERLAY as f32 / 2.) * (OVERLAY as f32 / 2.) {
                pixels[y * OVERLAY + x] = RED;
            }
        }
    }
    let glyphs: Vec<usize> = match count {
        0..=9 => vec![count],
        _ => vec![9, 10],
    };
    // Each glyph 3 pixels wide with 1 between, centered; scaled 2× when alone.
    let scale = if glyphs.len() == 1 { 2 } else { 1 };
    let width = glyphs.len() * 3 * scale + (glyphs.len() - 1);
    let (left, top) = ((OVERLAY - width) / 2, (OVERLAY - 5 * scale) / 2);
    for (i, glyph) in glyphs.iter().enumerate() {
        let x0 = left + i * (3 * scale + 1);
        for (row, bits) in GLYPHS[*glyph].iter().enumerate() {
            for col in 0..3 {
                if bits & (0b100 >> col) == 0 {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        pixels[(top + row * scale + sy) * OVERLAY + x0 + col * scale + sx] = WHITE;
                    }
                }
            }
        }
    }
    pixels
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::mpsc::{Sender, channel};

    const APP_URI: &str = "application://dev.orbit.Orbit.desktop";
    const PATH: &str = "/dev/orbit/Orbit/LauncherEntry";

    struct Badge {
        last: Option<usize>,
        tx: Option<Sender<usize>>,
    }

    static BADGE: Mutex<Badge> = Mutex::new(Badge { last: None, tx: None });

    pub fn show(count: usize, _: &gpui_kit::Window) {
        let Ok(mut badge) = BADGE.lock() else { return };
        // Nothing shown yet and nothing to show: don't open a connection.
        if badge.last == Some(count) || (badge.last.is_none() && count == 0) {
            return;
        }
        badge.last = Some(count);
        if badge.tx.is_none() {
            let (tx, rx) = channel::<usize>();
            let spawned = std::thread::Builder::new().name("orbit-badge".into()).spawn(move || {
                let connection = match zbus::blocking::Connection::session() {
                    Ok(connection) => connection,
                    Err(err) => {
                        log::debug!("no dock badge: {err}");
                        return;
                    }
                };
                // The connection lives as long as this thread.
                while let Ok(count) = rx.recv() {
                    let mut properties: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
                    properties.insert("count", zbus::zvariant::Value::from(count as i64));
                    properties.insert("count-visible", zbus::zvariant::Value::from(count > 0));
                    let body = (APP_URI, properties);
                    if let Err(err) = connection.emit_signal(None::<&str>, PATH, "com.canonical.Unity.LauncherEntry", "Update", &body) {
                        log::debug!("couldn't update the dock badge: {err}");
                    }
                }
            });
            if spawned.is_err() {
                return;
            }
            badge.tx = Some(tx);
        }
        if let Some(tx) = &badge.tx {
            let _ = tx.send(count);
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    /// The count shown; `usize::MAX` before the first.
    static LAST: AtomicUsize = AtomicUsize::new(usize::MAX);

    pub fn show(count: usize, _: &gpui_kit::Window) {
        // AppKit is main-thread only; the window's updates run there.
        let Some(mtm) = MainThreadMarker::new() else { return };
        let last = LAST.swap(count, Ordering::Relaxed);
        if last == count || (last == usize::MAX && count == 0) {
            return;
        }
        let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
        NSApplication::sharedApplication(mtm).dockTile().setBadgeLabel(label.as_deref());
    }
}

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};
    use windows::core::PCWSTR;

    use super::{OVERLAY, overlay_pixels};

    thread_local! {
        /// The taskbar, once reached, and the window and count last shown.
        static TASKBAR: RefCell<Option<ITaskbarList3>> = const { RefCell::new(None) };
        static LAST: RefCell<Option<(isize, usize)>> = const { RefCell::new(None) };
    }

    pub fn show(count: usize, window: &gpui_kit::Window) {
        let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
        let raw = handle.hwnd.get();
        let changed = LAST.with(|last| {
            let mut last = last.borrow_mut();
            let fresh = last.is_none() && count == 0;
            let same = *last == Some((raw, count));
            *last = Some((raw, count));
            !fresh && !same
        });
        if !changed {
            return;
        }
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        TASKBAR.with(|taskbar| {
            let mut taskbar = taskbar.borrow_mut();
            if taskbar.is_none() {
                // SAFETY: COM on this (the window's) thread; already set up
                // by the windowing code, which makes this a no-op.
                let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                // SAFETY: a plain COM activation of the shell's taskbar.
                let list: windows::core::Result<ITaskbarList3> = unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) };
                // SAFETY: HrInit is required once before other calls.
                *taskbar = list.ok().filter(|list| unsafe { list.HrInit() }.is_ok());
            }
            let Some(list) = taskbar.as_ref() else { return };
            if count == 0 {
                // SAFETY: a live window handle; a null icon clears the overlay.
                let _ = unsafe { list.SetOverlayIcon(hwnd, HICON(core::ptr::null_mut()), PCWSTR::null()) };
                return;
            }
            let Some(icon) = icon(count) else { return };
            let text: Vec<u16> = format!("{count} need you").encode_utf16().chain([0]).collect();
            // SAFETY: a live window handle, an icon made above and a
            // NUL-terminated description that outlives the call. The
            // taskbar keeps its own copy of the icon, so it is freed here.
            unsafe {
                let _ = list.SetOverlayIcon(hwnd, icon, PCWSTR(text.as_ptr()));
                let _ = DestroyIcon(icon);
            }
        });
    }

    /// The overlay as an icon: 32-bit color with alpha, and an empty mask.
    fn icon(count: usize) -> Option<HICON> {
        let pixels = overlay_pixels(count);
        let side = OVERLAY as i32;
        // SAFETY: `pixels` holds side² 32-bit pixels and outlives the calls;
        // both bitmaps are deleted once the icon holds its own copies.
        unsafe {
            let color = CreateBitmap(side, side, 1, 32, Some(pixels.as_ptr().cast()));
            let mask = CreateBitmap(side, side, 1, 1, None);
            let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&info).ok();
            let _ = DeleteObject(color.into());
            let _ = DeleteObject(mask.into());
            icon
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod imp {
    pub fn show(_: usize, _: &gpui_kit::Window) {}
}

#[cfg(test)]
mod tests {
    use super::{OVERLAY, overlay_pixels};

    /// The icon as text: `#` red, `o` white, `.` clear.
    fn art(count: usize) -> Vec<String> {
        overlay_pixels(count)
            .chunks(OVERLAY)
            .map(|row| {
                row.iter()
                    .map(|p| match *p {
                        0 => '.',
                        0xFFFF_FFFF => 'o',
                        _ => '#',
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_overlay_is_a_red_disc_with_the_count() {
        let one = art(1);
        assert_eq!(one.len(), OVERLAY);
        assert!(one[0].starts_with('.') && one[0].ends_with('.'), "round: {}", one[0]);
        assert!(one[OVERLAY / 2].starts_with('#'), "the disc reaches the edge: {}", one[OVERLAY / 2]);
        // A 1 at twice the size: its foot is six pixels wide.
        assert!(one.iter().any(|row| row.contains("oooooo")), "{one:#?}");
        // Past nine: 9+, at one size.
        let many = art(12);
        assert_eq!(many, art(99));
        assert!(many.iter().any(|row| row.contains("ooo#ooo")), "a 9 and a + side by side: {many:#?}");
        assert_ne!(art(3), art(8));
    }
}
