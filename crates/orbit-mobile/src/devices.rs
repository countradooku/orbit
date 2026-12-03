//! The Devices page on the phone: the iOS Simulators and Android devices
//! the paired computer sees, each screen streamed and driven from the
//! phone, through the same host command the desktop's Devices window uses
//! ([`HostCommand::Devices`]).
//!
//! Screens are pulled, not pushed: the page asks for the next one when the
//! last has been drawn, at most [`SCREEN_EVERY_MS`] apart
//! ([`next_screen_in_ms`]), so a slow link never queues images. A touch on
//! the drawn screen becomes a tap at the device's pixel ([`tap_point`]).
//! Listing and screens work on a read-only pairing; input does not, and
//! the host says so.

use orbit_proto::{Command, DeviceCommand, DeviceInfo, DeviceInput, DeviceKind, DeviceReply, HostCommand, HostReply, Reply};

use crate::core::OrbitCore;
use crate::model::MobileError;

/// The shortest gap between two screens asked for: about three a second,
/// like the desktop window.
pub const SCREEN_EVERY_MS: u64 = 330;

/// A device the computer can stream, with what the phone can do to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    /// The simulator's UDID or the Android serial.
    pub id: String,
    pub name: String,
    /// "iOS Simulator", "Android".
    pub kind: String,
    /// A touch on its screen is a tap (Android; a simulator when the
    /// computer has `idb`).
    pub taps: bool,
    /// It takes typed text and Home (Android; a simulator with `idb`).
    pub keys: bool,
    /// It has a Back button (Android).
    pub back: bool,
    /// Why it can't be driven, empty when it can: a simulator without
    /// `idb` takes links only.
    pub limit: String,
}

impl DeviceRow {
    pub fn of(info: &DeviceInfo) -> DeviceRow {
        let (kind, back) = match info.kind {
            DeviceKind::IosSimulator => ("iOS Simulator", false),
            DeviceKind::Android => ("Android", true),
        };
        let limit = if info.taps {
            String::new()
        } else {
            "Opens links only: install Meta’s idb on the computer for taps and typing.".to_owned()
        };
        DeviceRow { id: info.id.clone(), name: info.name.clone(), kind: kind.to_owned(), taps: info.taps, keys: info.taps, back, limit }
    }
}

/// A device's screen: a PNG and its size in pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceScreen {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// The device pixel under a touch at (`x`, `y`) of an area `area_w` ×
/// `area_h` (any unit) where a `screen_w` × `screen_h` screen is drawn
/// fit and centred; `None` outside the drawn screen.
pub fn tap_point(area_w: f32, area_h: f32, screen_w: u32, screen_h: u32, x: f32, y: f32) -> Option<(u32, u32)> {
    if area_w <= 0.0 || area_h <= 0.0 || screen_w == 0 || screen_h == 0 {
        return None;
    }
    let scale = (area_w / screen_w as f32).min(area_h / screen_h as f32);
    let (drawn_w, drawn_h) = (screen_w as f32 * scale, screen_h as f32 * scale);
    let (left, top) = ((area_w - drawn_w) / 2.0, (area_h - drawn_h) / 2.0);
    let (dx, dy) = (x - left, y - top);
    if dx < 0.0 || dy < 0.0 || dx >= drawn_w || dy >= drawn_h {
        return None;
    }
    Some((((dx / scale) as u32).min(screen_w - 1), ((dy / scale) as u32).min(screen_h - 1)))
}

/// How long to wait before asking for the next screen, when the last one
/// took `took_ms` to arrive.
pub fn next_screen_in_ms(took_ms: u64) -> u64 {
    SCREEN_EVERY_MS.saturating_sub(took_ms)
}

/// An address typed for Open link: `http(s)://` kept, a bare host gets
/// `https://`, other schemes (an app's own `myapp://`) kept; `None` when
/// empty or with spaces.
pub fn link_of(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    if typed.contains("://") { Some(typed.to_owned()) } else { Some(format!("https://{typed}")) }
}

fn other() -> MobileError {
    MobileError::host("The computer answered something else.")
}

impl OrbitCore {
    async fn devices_call(&self, command: DeviceCommand) -> Result<Reply, MobileError> {
        self.inner.ask(Command::Host(HostCommand::Devices(command))).await
    }

    /// The simulators and Android devices running on the computer now.
    pub async fn devices(&self) -> Result<Vec<DeviceRow>, MobileError> {
        match self.devices_call(DeviceCommand::List).await? {
            Reply::Host(HostReply::Devices(DeviceReply::List(list))) => Ok(list.iter().map(DeviceRow::of).collect()),
            _ => Err(other()),
        }
    }

    /// The device's screen now.
    pub async fn device_screen(&self, device: String) -> Result<DeviceScreen, MobileError> {
        match self.devices_call(DeviceCommand::Screen { device }).await? {
            Reply::Host(HostReply::Devices(DeviceReply::Screen { png, width, height })) => Ok(DeviceScreen { png, width, height }),
            _ => Err(other()),
        }
    }

    async fn device_input(&self, device: String, input: DeviceInput) -> Result<(), MobileError> {
        match self.devices_call(DeviceCommand::Input { device, input }).await? {
            Reply::Done => Ok(()),
            _ => Err(other()),
        }
    }

    /// A tap at a pixel of the device's screen (see [`tap_point`]).
    pub async fn device_tap(&self, device: String, x: u32, y: u32) -> Result<(), MobileError> {
        self.device_input(device, DeviceInput::Tap { x, y }).await
    }

    /// Types `text` into whatever has the focus on the device.
    pub async fn device_type(&self, device: String, text: String) -> Result<(), MobileError> {
        if text.is_empty() {
            return Ok(());
        }
        self.device_input(device, DeviceInput::Text(text)).await
    }

    pub async fn device_home(&self, device: String) -> Result<(), MobileError> {
        self.device_input(device, DeviceInput::Home).await
    }

    pub async fn device_back(&self, device: String) -> Result<(), MobileError> {
        self.device_input(device, DeviceInput::Back).await
    }

    /// Opens a link on the device (a web page or an app's own scheme).
    pub async fn device_open(&self, device: String, typed: String) -> Result<(), MobileError> {
        let url = link_of(&typed).ok_or_else(|| MobileError::invalid("Type an address to open."))?;
        self.device_input(device, DeviceInput::OpenUrl(url)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_say_what_each_device_takes() {
        let android = DeviceRow::of(&DeviceInfo { kind: DeviceKind::Android, id: "emulator-5554".into(), name: "Pixel 9".into(), taps: true });
        assert_eq!((android.kind.as_str(), android.taps, android.keys, android.back, android.limit.as_str()), ("Android", true, true, true, ""));
        let sim = DeviceRow::of(&DeviceInfo { kind: DeviceKind::IosSimulator, id: "A".into(), name: "iPhone 17".into(), taps: false });
        assert_eq!((sim.kind.as_str(), sim.taps, sim.keys, sim.back), ("iOS Simulator", false, false, false));
        assert!(sim.limit.contains("idb"));
        let sim_idb = DeviceRow::of(&DeviceInfo { taps: true, ..DeviceInfo { kind: DeviceKind::IosSimulator, id: "A".into(), name: "x".into(), taps: false } });
        assert!(sim_idb.keys && !sim_idb.back && sim_idb.limit.is_empty());
    }

    #[test]
    fn a_touch_maps_to_the_pixel_of_the_screen_drawn_fit_and_centred() {
        // A 1080 × 2400 screen in a 400 × 600 area: drawn 270 × 600, 65 from the left.
        assert_eq!(tap_point(400.0, 600.0, 1080, 2400, 65.0, 0.0), Some((0, 0)));
        assert_eq!(tap_point(400.0, 600.0, 1080, 2400, 200.0, 300.0), Some((540, 1200)));
        assert_eq!(tap_point(400.0, 600.0, 1080, 2400, 334.9, 599.9), Some((1079, 2399)));
        // The bars beside it are not the screen.
        assert_eq!(tap_point(400.0, 600.0, 1080, 2400, 10.0, 300.0), None);
        assert_eq!(tap_point(400.0, 600.0, 1080, 2400, 390.0, 300.0), None);
        // A wide screen in a tall area: bars above and below.
        assert_eq!(tap_point(300.0, 600.0, 600, 300, 150.0, 200.0), None);
        assert_eq!(tap_point(300.0, 600.0, 600, 300, 150.0, 300.0), Some((300, 150)));
        // Nothing drawn yet.
        assert_eq!(tap_point(0.0, 600.0, 600, 300, 1.0, 1.0), None);
        assert_eq!(tap_point(300.0, 600.0, 0, 0, 1.0, 1.0), None);
    }

    #[test]
    fn screens_are_paced_to_about_three_a_second() {
        assert_eq!(next_screen_in_ms(0), SCREEN_EVERY_MS);
        assert_eq!(next_screen_in_ms(100), SCREEN_EVERY_MS - 100);
        assert_eq!(next_screen_in_ms(2_000), 0);
    }

    #[test]
    fn typed_links_get_a_scheme_when_bare() {
        assert_eq!(link_of(" example.com "), Some("https://example.com".into()));
        assert_eq!(link_of("http://localhost:3000"), Some("http://localhost:3000".into()));
        assert_eq!(link_of("myapp://open/7"), Some("myapp://open/7".into()));
        assert_eq!(link_of("  "), None);
        assert_eq!(link_of("two words"), None);
    }
}
