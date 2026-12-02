//! Things on the host's screen that the client shows: the iOS Simulators
//! and Android devices the host sees ([`DeviceCommand`]), and pages of a
//! headless browser running on the host ([`HostBrowserCommand`]).
//!
//! Both are asked for through [`HostCommand::Devices`](crate::HostCommand::Devices)
//! and [`HostCommand::Browser`](crate::HostCommand::Browser), so they work
//! the same on this computer's background host and on a remote one. Screens
//! and frames are pulled, not pushed: a client asks for the next one when it
//! has drawn the last, which keeps a slow link from queueing images, and no
//! other client receives them. None of these types are logged.

use bitcode::{Decode, Encode};

/// What [`HostCommand::Devices`](crate::HostCommand::Devices) asks.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum DeviceCommand {
    /// The booted simulators and ready Android devices the host sees.
    /// Replies [`DeviceReply::List`].
    List,
    /// The device's screen now, as a PNG. Replies [`DeviceReply::Screen`].
    Screen { device: String },
    /// Something done to the device. Replies `Done`, or fails saying why
    /// the device can't take it.
    Input { device: String, input: DeviceInput },
}

/// A device the host can stream.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct DeviceInfo {
    pub kind: DeviceKind,
    /// The simulator's UDID or the Android serial.
    pub id: String,
    pub name: String,
    /// Whether a click on its screen is a tap: always on Android; on a
    /// simulator when the host has `idb` (simctl has no taps).
    pub taps: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum DeviceKind {
    IosSimulator,
    Android,
}

/// What a person does to a device.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum DeviceInput {
    /// A tap at a point of the screen, in the screenshot's pixels.
    Tap { x: u32, y: u32 },
    Text(String),
    Home,
    Back,
    OpenUrl(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum DeviceReply {
    List(Vec<DeviceInfo>),
    /// A PNG of the screen and its size in pixels.
    Screen { png: Vec<u8>, width: u32, height: u32 },
}

/// What [`HostCommand::Browser`](crate::HostCommand::Browser) asks: pages of
/// a headless Chrome on the host, streamed as a screencast. A page belongs
/// to the connection that opened it in spirit only: any client may drive
/// it by id, and it closes when asked or when nobody has asked for its
/// frames for a minute.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum HostBrowserCommand {
    /// Opens a page at `url`, its viewport `width` × `height` CSS pixels at
    /// `scale_percent` (200 on a HiDPI screen). Replies
    /// [`HostBrowserReply::Opened`].
    Open { url: String, width: u32, height: u32, scale_percent: u16 },
    /// The page's newest frame if it is newer than frame `after`, waiting up
    /// to a second for one. Replies [`HostBrowserReply::Frame`] (`None`:
    /// nothing new yet).
    Frame { page: u64, after: u64 },
    /// Input for the page. Replies `Done`.
    Input { page: u64, input: HostBrowserInput },
    Navigate { page: u64, url: String },
    Back { page: u64 },
    Forward { page: u64 },
    Reload { page: u64 },
    /// The client's area for the page changed.
    Resize { page: u64, width: u32, height: u32, scale_percent: u16 },
    Close { page: u64 },
}

/// Modifier keys held, as bits: Alt 1, Ctrl 2, Meta (Command) 4, Shift 8,
/// the DevTools Protocol's own numbering.
pub type Modifiers = u8;

/// Input for a host browser page, in the page's CSS pixels.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum HostBrowserInput {
    Mouse { kind: MouseKind, x: i32, y: i32, button: PointerButton, clicks: u8, modifiers: Modifiers },
    /// A wheel turn at a point, by `dx` and `dy` CSS pixels.
    Wheel { x: i32, y: i32, dx: i32, dy: i32, modifiers: Modifiers },
    /// A key pressed or let go: its DOM `key` ("a", "Enter"), `code`
    /// ("KeyA") and Windows virtual key code, and the text it types.
    Key { down: bool, key: String, code: String, key_code: u32, text: String, modifiers: Modifiers },
    /// Text typed as a whole (an input method's commit, a paste).
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum MouseKind {
    Press,
    Release,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PointerButton {
    None,
    Left,
    Middle,
    Right,
}

/// One screencast frame of a host browser page and the page's state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct HostBrowserFrame {
    /// Counts up from 1 per page; ask for frames `after` the last one drawn.
    pub seq: u64,
    pub jpeg: Vec<u8>,
    /// The frame's size in device pixels.
    pub width: u32,
    pub height: u32,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum HostBrowserReply {
    Opened { page: u64 },
    Frame(Option<Box<HostBrowserFrame>>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, HostCommand, HostReply, Reply, decode, encode};

    #[test]
    fn devices_round_trip() {
        let cmd = Command::Host(HostCommand::Devices(DeviceCommand::Input {
            device: "emulator-5554".into(),
            input: DeviceInput::Tap { x: 10, y: 20 },
        }));
        assert_eq!(decode::<Command>(&encode(&cmd)).unwrap(), cmd);
        let reply = Reply::Host(HostReply::Devices(DeviceReply::List(vec![DeviceInfo {
            kind: DeviceKind::IosSimulator,
            id: "AB-12".into(),
            name: "iPhone 17".into(),
            taps: true,
        }])));
        assert_eq!(decode::<Reply>(&encode(&reply)).unwrap(), reply);
        let screen = Reply::Host(HostReply::Devices(DeviceReply::Screen { png: vec![0x89, b'P'], width: 2, height: 3 }));
        assert_eq!(decode::<Reply>(&encode(&screen)).unwrap(), screen);
    }

    #[test]
    fn host_browser_round_trips() {
        for command in [
            HostBrowserCommand::Open { url: "http://localhost:5173".into(), width: 800, height: 600, scale_percent: 200 },
            HostBrowserCommand::Frame { page: 1, after: 7 },
            HostBrowserCommand::Input {
                page: 1,
                input: HostBrowserInput::Mouse {
                    kind: MouseKind::Press,
                    x: 4,
                    y: -1,
                    button: PointerButton::Left,
                    clicks: 2,
                    modifiers: 8,
                },
            },
            HostBrowserCommand::Input {
                page: 1,
                input: HostBrowserInput::Key {
                    down: true,
                    key: "a".into(),
                    code: "KeyA".into(),
                    key_code: 65,
                    text: "a".into(),
                    modifiers: 0,
                },
            },
            HostBrowserCommand::Close { page: 1 },
        ] {
            let cmd = Command::Host(HostCommand::Browser(command));
            assert_eq!(decode::<Command>(&encode(&cmd)).unwrap(), cmd);
        }
        let frame = HostBrowserFrame { seq: 3, jpeg: vec![0xFF, 0xD8], width: 1600, height: 1200, title: "App".into(), ..Default::default() };
        let reply = Reply::Host(HostReply::Browser(HostBrowserReply::Frame(Some(Box::new(frame)))));
        assert_eq!(decode::<Reply>(&encode(&reply)).unwrap(), reply);
    }

    #[test]
    fn reading_devices_is_read_only_and_driving_them_is_not() {
        let allowed = |c: HostCommand| Command::Host(c).allowed_read_only();
        assert!(allowed(HostCommand::Devices(DeviceCommand::List)));
        assert!(allowed(HostCommand::Devices(DeviceCommand::Screen { device: "x".into() })));
        assert!(!allowed(HostCommand::Devices(DeviceCommand::Input { device: "x".into(), input: DeviceInput::Home })));
        assert!(!allowed(HostCommand::Browser(HostBrowserCommand::Frame { page: 1, after: 0 })));
    }
}
