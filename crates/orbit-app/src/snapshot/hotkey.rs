//! A system-wide shortcut: pressed in any app, it reaches Orbit.
//!
//! * **macOS**: Carbon's `RegisterEventHotKey`, the API macOS keeps for
//!   global shortcuts; it needs no Accessibility permission.
//! * **Windows**: `RegisterHotKey` on a thread of its own with a message loop.
//! * **Linux**: no API works across X11 and every Wayland compositor, so the
//!   desktop's own shortcut settings run `xdg-open orbit://snapshot`
//!   (Settings › SnapShot sets that up on GNOME and shows the line for the
//!   others); [`supported`] is false.

use futures::channel::mpsc::UnboundedSender;

use super::shortcut::{Chord, Key};

/// Whether Orbit registers the shortcut itself on this system.
pub fn supported() -> bool {
    cfg!(any(target_os = "macos", windows))
}

/// A registered shortcut; dropping it unregisters it.
pub struct Hotkey {
    #[cfg(target_os = "macos")]
    inner: mac::Registration,
    #[cfg(windows)]
    inner: win::Registration,
}

/// Registers `chord` so each press sends on `pressed`. Fails when another
/// app holds the chord, or where Orbit can't register one ([`supported`]).
pub fn register(chord: &Chord, pressed: UnboundedSender<()>) -> Result<Hotkey, String> {
    #[cfg(target_os = "macos")]
    {
        mac::register(chord, pressed).map(|inner| Hotkey { inner })
    }
    #[cfg(windows)]
    {
        win::register(chord, pressed).map(|inner| Hotkey { inner })
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (chord, pressed);
        Err("Set the shortcut in your desktop's keyboard settings.".to_owned())
    }
}

impl Hotkey {
    #[allow(dead_code)]
    fn keep(&self) {
        #[cfg(any(target_os = "macos", windows))]
        let _ = &self.inner;
    }
}

/// macOS virtual key codes (ANSI layout) for the keys a chord can end in.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn mac_key_code(key: Key) -> Option<u32> {
    Some(match key {
        Key::Letter(c) => {
            const LETTERS: &[(char, u32)] = &[
                ('a', 0), ('s', 1), ('d', 2), ('f', 3), ('h', 4), ('g', 5), ('z', 6), ('x', 7), ('c', 8), ('v', 9),
                ('b', 11), ('q', 12), ('w', 13), ('e', 14), ('r', 15), ('y', 16), ('t', 17), ('o', 31), ('u', 32),
                ('i', 34), ('p', 35), ('l', 37), ('j', 38), ('k', 40), ('n', 45), ('m', 46),
            ];
            LETTERS.iter().find(|(l, _)| *l == c)?.1
        }
        Key::Digit(d) => [29, 18, 19, 20, 21, 23, 22, 26, 28, 25][usize::from(d.min(9))],
        Key::Function(n) => [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111][usize::from(n.clamp(1, 12) - 1)],
        Key::Space => 49,
    })
}

/// Windows virtual-key codes for the keys a chord can end in.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn windows_key_code(key: Key) -> u32 {
    match key {
        Key::Letter(c) => c.to_ascii_uppercase() as u32,
        Key::Digit(d) => 0x30 + u32::from(d),
        Key::Function(n) => 0x6F + u32::from(n),
        Key::Space => 0x20,
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;
    use std::sync::{Mutex, OnceLock};

    use futures::channel::mpsc::UnboundedSender;

    use super::super::shortcut::Chord;

    type OsStatus = i32;
    type EventTargetRef = *mut c_void;
    type EventHandlerRef = *mut c_void;
    type EventHandlerCallRef = *mut c_void;
    type EventRef = *mut c_void;
    type EventHotKeyRef = *mut c_void;
    type EventHandlerProc = extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OsStatus;

    #[repr(C)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventHotKeyId {
        signature: u32,
        id: u32,
    }

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> EventTargetRef;
        fn InstallEventHandler(
            target: EventTargetRef,
            handler: EventHandlerProc,
            types: u32,
            list: *const EventTypeSpec,
            user_data: *mut c_void,
            out: *mut EventHandlerRef,
        ) -> OsStatus;
        fn RegisterEventHotKey(
            code: u32,
            modifiers: u32,
            id: EventHotKeyId,
            target: EventTargetRef,
            options: u32,
            out: *mut EventHotKeyRef,
        ) -> OsStatus;
        fn UnregisterEventHotKey(hotkey: EventHotKeyRef) -> OsStatus;
    }

    const KEYBOARD_CLASS: u32 = u32::from_be_bytes(*b"keyb");
    const HOT_KEY_PRESSED: u32 = 5;
    const SIGNATURE: u32 = u32::from_be_bytes(*b"OrSn");
    /// `eventHotKeyExistsErr`: another app registered the chord.
    const TAKEN: OsStatus = -9878;

    /// Where presses go: the one registration's channel.
    fn pressed_slot() -> &'static Mutex<Option<UnboundedSender<()>>> {
        static SLOT: OnceLock<Mutex<Option<UnboundedSender<()>>>> = OnceLock::new();
        SLOT.get_or_init(Mutex::default)
    }

    extern "C" fn on_hot_key(_: EventHandlerCallRef, _: EventRef, _: *mut c_void) -> OsStatus {
        if let Some(pressed) = pressed_slot().lock().ok().and_then(|s| s.clone()) {
            let _ = pressed.unbounded_send(());
        }
        0
    }

    /// The application's handler for hot keys, installed once.
    fn install_handler() -> Result<(), String> {
        static INSTALLED: OnceLock<OsStatus> = OnceLock::new();
        let status = *INSTALLED.get_or_init(|| {
            let spec = EventTypeSpec { event_class: KEYBOARD_CLASS, event_kind: HOT_KEY_PRESSED };
            let mut handler: EventHandlerRef = std::ptr::null_mut();
            // SAFETY: the spec outlives the call; the handler is a plain
            // function that never unwinds.
            unsafe { InstallEventHandler(GetApplicationEventTarget(), on_hot_key, 1, &spec, std::ptr::null_mut(), &mut handler) }
        });
        if status == 0 { Ok(()) } else { Err(format!("macOS refused the shortcut handler (error {status}).")) }
    }

    pub(super) struct Registration(EventHotKeyRef);

    impl Drop for Registration {
        fn drop(&mut self) {
            // SAFETY: the reference came from RegisterEventHotKey and is
            // unregistered once.
            unsafe { UnregisterEventHotKey(self.0) };
            if let Ok(mut slot) = pressed_slot().lock() {
                *slot = None;
            }
        }
    }

    pub(super) fn register(chord: &Chord, pressed: UnboundedSender<()>) -> Result<Registration, String> {
        install_handler()?;
        let code = super::mac_key_code(chord.key).ok_or("That key can't be a global shortcut on macOS.")?;
        let mut modifiers = 0;
        for (on, bit) in [(chord.cmd, 1 << 8), (chord.shift, 1 << 9), (chord.alt, 1 << 11), (chord.ctrl, 1 << 12)] {
            if on {
                modifiers |= bit;
            }
        }
        if let Ok(mut slot) = pressed_slot().lock() {
            *slot = Some(pressed);
        }
        let mut hotkey: EventHotKeyRef = std::ptr::null_mut();
        let id = EventHotKeyId { signature: SIGNATURE, id: 1 };
        // SAFETY: plain values and an out pointer to a local.
        let status = unsafe { RegisterEventHotKey(code, modifiers, id, GetApplicationEventTarget(), 0, &mut hotkey) };
        match status {
            0 => Ok(Registration(hotkey)),
            TAKEN => Err(format!("Another app already uses {}.", chord.label())),
            other => Err(format!("macOS refused {} (error {other}).", chord.label())),
        }
    }
}

#[cfg(windows)]
mod win {
    use futures::channel::mpsc::UnboundedSender;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, PostThreadMessageW, WM_HOTKEY, WM_QUIT};

    use super::super::shortcut::Chord;

    /// The message loop thread that owns the hot key.
    pub(super) struct Registration {
        thread: u32,
    }

    impl Drop for Registration {
        fn drop(&mut self) {
            // SAFETY: posting to a thread id; harmless if it has ended.
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }

    pub(super) fn register(chord: &Chord, pressed: UnboundedSender<()>) -> Result<Registration, String> {
        let mut modifiers = MOD_NOREPEAT;
        for (on, bit) in [(chord.alt, MOD_ALT), (chord.ctrl, MOD_CONTROL), (chord.shift, MOD_SHIFT), (chord.cmd, MOD_WIN)] {
            if on {
                modifiers = HOT_KEY_MODIFIERS(modifiers.0 | bit.0);
            }
        }
        let key = super::windows_key_code(chord.key);
        let label = chord.label();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        std::thread::Builder::new()
            .name("snapshot-hotkey".into())
            .spawn(move || {
                // SAFETY: the hot key belongs to this thread, whose loop
                // reads its messages until WM_QUIT.
                unsafe {
                    if RegisterHotKey(None, 1, modifiers, key).is_err() {
                        let _ = ready_tx.send(Err(format!("Another app already uses {label}.")));
                        return;
                    }
                    let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        if msg.message == WM_HOTKEY {
                            let _ = pressed.unbounded_send(());
                        }
                    }
                    let _ = UnregisterHotKey(None, 1);
                }
            })
            .map_err(|err| err.to_string())?;
        let thread = ready_rx.recv().map_err(|err| err.to_string())??;
        Ok(Registration { thread })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_codes_on_each_system() {
        assert_eq!(mac_key_code(Key::Letter('a')), Some(0));
        assert_eq!(mac_key_code(Key::Digit(2)), Some(19));
        assert_eq!(mac_key_code(Key::Function(12)), Some(111));
        assert_eq!(windows_key_code(Key::Letter('s')), 0x53);
        assert_eq!(windows_key_code(Key::Digit(2)), 0x32);
        assert_eq!(windows_key_code(Key::Function(1)), 0x70);
    }
}
