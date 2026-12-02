//! How pages look and what the address field does with words: the search
//! engine, the zoom, the emulated colour scheme and device. Pure values and
//! one GPUI global, [`PageDefaults`], that new pages start from.

use gpui_kit::{App, Global};
use url::Url;

use crate::address::{AddressError, parse_address};

/// What the address field searches with when the text is not an address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SearchEngine {
    #[default]
    DuckDuckGo,
    Google,
    Bing,
    Brave,
    Kagi,
    Ecosia,
    /// A template with `%s` where the query goes, such as
    /// `https://search.example/?q=%s`.
    Custom(String),
}

impl SearchEngine {
    /// The built-in engines, in the order a setting lists them.
    pub const BUILT_IN: [Self; 6] = [Self::DuckDuckGo, Self::Google, Self::Bing, Self::Brave, Self::Kagi, Self::Ecosia];

    /// A stable name for settings files.
    pub fn key(&self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Google => "google",
            Self::Bing => "bing",
            Self::Brave => "brave",
            Self::Kagi => "kagi",
            Self::Ecosia => "ecosia",
            Self::Custom(_) => "custom",
        }
    }

    /// The engine a settings file names; `custom` takes its template.
    pub fn from_key(key: &str, custom: &str) -> Option<Self> {
        if key == "custom" {
            return Some(Self::Custom(custom.to_owned()));
        }
        Self::BUILT_IN.into_iter().find(|e| e.key() == key)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::Brave => "Brave Search",
            Self::Kagi => "Kagi",
            Self::Ecosia => "Ecosia",
            Self::Custom(_) => "Custom",
        }
    }

    fn template(&self) -> &str {
        match self {
            Self::DuckDuckGo => "https://duckduckgo.com/?q=%s",
            Self::Google => "https://www.google.com/search?q=%s",
            Self::Bing => "https://www.bing.com/search?q=%s",
            Self::Brave => "https://search.brave.com/search?q=%s",
            Self::Kagi => "https://kagi.com/search?q=%s",
            Self::Ecosia => "https://www.ecosia.org/search?q=%s",
            Self::Custom(template) => template,
        }
    }

    /// The results page for `query`, or `None` when a custom template is
    /// not a web address with `%s` in it.
    pub fn search_url(&self, query: &str) -> Option<Url> {
        let template = self.template().trim();
        if !template.contains("%s") {
            return None;
        }
        let encoded: String = url::form_urlencoded::byte_serialize(query.trim().as_bytes()).collect();
        let url = Url::parse(&template.replacen("%s", &encoded, 1)).ok()?;
        matches!(url.scheme(), "http" | "https").then_some(url)
    }

    /// Whether a custom template can be used ([`search_url`](Self::search_url)
    /// gives an address for it).
    pub fn is_valid(&self) -> bool {
        self.search_url("orbit").is_some()
    }
}

/// What typed text opens: an address when it is one (see
/// [`parse_address`]), otherwise a search for it.
pub fn resolve_address(text: &str, search: &SearchEngine) -> Result<Url, AddressError> {
    match parse_address(text) {
        Ok(url) => Ok(url),
        Err(AddressError::Empty) => Err(AddressError::Empty),
        Err(error) => search.search_url(text).ok_or(error),
    }
}

/// The colour scheme a page is told the system uses (`prefers-color-scheme`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    /// What the system uses.
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// The media feature value to emulate, or `None` to follow the system.
    pub(crate) fn media(self) -> Option<&'static str> {
        match self {
            Self::System => None,
            Self::Light => Some("light"),
            Self::Dark => Some("dark"),
        }
    }
}

/// A device whose screen the page is laid out for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub key: &'static str,
    pub label: &'static str,
    /// The portrait size in CSS pixels.
    pub width: u32,
    pub height: u32,
    /// Its device pixel ratio.
    pub scale: u32,
    /// Whether it is a touch screen (the page sees `pointer: coarse` and
    /// touch events) with a mobile browser's user agent.
    pub mobile: bool,
}

/// The presets the viewport menu offers, phones first.
pub const DEVICES: [Device; 6] = [
    Device { key: "iphone-se", label: "iPhone SE", width: 375, height: 667, scale: 2, mobile: true },
    Device { key: "iphone-15", label: "iPhone 15", width: 393, height: 852, scale: 3, mobile: true },
    Device { key: "pixel-8", label: "Pixel 8", width: 412, height: 915, scale: 3, mobile: true },
    Device { key: "ipad-mini", label: "iPad mini", width: 744, height: 1133, scale: 2, mobile: true },
    Device { key: "ipad-pro", label: "iPad Pro 12.9″", width: 1024, height: 1366, scale: 2, mobile: true },
    Device { key: "laptop", label: "Laptop", width: 1280, height: 800, scale: 2, mobile: false },
];

/// How the page is laid out: at the panel's size, or as a device would.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Viewport {
    /// The page fills the panel.
    #[default]
    Fill,
    /// A device's screen, upright or turned.
    Device { device: Device, landscape: bool },
    /// Any size, dragged out by the page's edges (freeform), in CSS pixels.
    Custom { width: u32, height: u32 },
}

/// What [Clear cache and Clear cookies](crate::BrowserView::clear_data) remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearData {
    /// Every cached response of the preview's profile.
    Cache,
    /// Every cookie of the preview's profile.
    Cookies,
}

impl Viewport {
    /// The smallest freeform size, a narrow phone's width.
    pub const MIN_CUSTOM: u32 = 200;
    /// The largest freeform size on either side.
    pub const MAX_CUSTOM: u32 = 4096;

    /// A freeform size, kept within [`Self::MIN_CUSTOM`] and [`Self::MAX_CUSTOM`].
    pub fn custom(width: u32, height: u32) -> Self {
        let clamp = |v: u32| v.clamp(Self::MIN_CUSTOM, Self::MAX_CUSTOM);
        Self::Custom { width: clamp(width), height: clamp(height) }
    }

    /// Whether the page's size is dragged out by hand.
    pub fn is_custom(self) -> bool {
        matches!(self, Self::Custom { .. })
    }
    /// A device by key; anything else fills the panel.
    pub fn from_key(key: &str, landscape: bool) -> Self {
        DEVICES.iter().find(|d| d.key == key).map_or(Self::Fill, |&device| Self::Device { device, landscape })
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::Device { device, .. } => device.key,
            Self::Custom { .. } => "custom",
        }
    }

    pub fn is_landscape(self) -> bool {
        matches!(self, Self::Device { landscape: true, .. })
    }

    /// The emulated screen's CSS size, or `None` to fill.
    pub fn size(self) -> Option<(u32, u32)> {
        match self {
            Self::Fill => None,
            Self::Device { device, landscape: false } => Some((device.width, device.height)),
            Self::Device { device, landscape: true } => Some((device.height, device.width)),
            Self::Custom { width, height } => Some((width, height)),
        }
    }

    /// The same device turned the other way; filling stays filling.
    pub fn rotated(self) -> Self {
        match self {
            Self::Fill => Self::Fill,
            Self::Device { device, landscape } => Self::Device { device, landscape: !landscape },
            Self::Custom { width, height } => Self::Custom { width: height, height: width },
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Fill => "Fill the panel".to_owned(),
            Self::Device { device, .. } => {
                let (w, h) = self.size().unwrap_or((device.width, device.height));
                format!("{} · {w}×{h}", device.label)
            }
            Self::Custom { width, height } => format!("Freeform · {width}×{height}"),
        }
    }

    /// The emulated device, when there is one.
    pub fn device(self) -> Option<Device> {
        match self {
            Self::Fill | Self::Custom { .. } => None,
            Self::Device { device, .. } => Some(device),
        }
    }

    /// Where a `width`×`height` page goes inside a panel of `available`
    /// size, scaled down (never up) to fit: its origin and the scale. The
    /// page is centered.
    pub fn fit(width: f32, height: f32, available: (f32, f32)) -> ((f32, f32), f32) {
        if width <= 0. || height <= 0. {
            return ((0., 0.), 1.);
        }
        let scale = (available.0 / width).min(available.1 / height).min(1.);
        let origin = (((available.0 - width * scale) / 2.).max(0.), ((available.1 - height * scale) / 2.).max(0.));
        (origin, scale)
    }
}

/// Where a page goes in a panel and how big it is laid out, for a
/// viewport and a zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageLayout {
    /// The page's top left, from the panel's.
    pub offset: (f32, f32),
    /// Its size in the panel, in window pixels.
    pub drawn: (f32, f32),
    /// The size the page lays itself out at, in CSS pixels.
    pub css: (u32, u32),
    /// Window pixels per CSS pixel: the zoom, times the scaling a device
    /// screen needs to fit.
    pub factor: f32,
}

impl PageLayout {
    /// The layout of a page in a `panel`-sized area.
    pub fn new(panel: (f32, f32), viewport: Viewport, zoom: f32) -> Self {
        let zoom = if zoom.is_finite() && zoom > 0. { zoom } else { 1. };
        match viewport.size() {
            None => {
                let css = ((panel.0 / zoom).round().max(1.) as u32, (panel.1 / zoom).round().max(1.) as u32);
                Self { offset: (0., 0.), drawn: panel, css, factor: zoom }
            }
            Some((width, height)) => {
                let (offset, fit) = Viewport::fit(width as f32, height as f32, panel);
                let css = (((width as f32) / zoom).round().max(1.) as u32, ((height as f32) / zoom).round().max(1.) as u32);
                Self { offset, drawn: (width as f32 * fit, height as f32 * fit), css, factor: fit * zoom }
            }
        }
    }

    /// A panel position (from its top left) in the page's CSS pixels.
    pub fn to_css(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.offset.0) / self.factor, (y - self.offset.1) / self.factor)
    }
}

/// The zoom steps, as browsers offer them.
pub const ZOOM_STEPS: [f32; 13] = [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

/// The next zoom step after `zoom` (`up`) or before it, staying within the steps.
pub fn step_zoom(zoom: f32, up: bool) -> f32 {
    let next = if up {
        ZOOM_STEPS.iter().copied().find(|&z| z > zoom + 0.001)
    } else {
        ZOOM_STEPS.iter().rev().copied().find(|&z| z < zoom - 0.001)
    };
    next.unwrap_or(if up { ZOOM_STEPS[ZOOM_STEPS.len() - 1] } else { ZOOM_STEPS[0] })
}

/// `110%` for 1.1.
pub fn zoom_label(zoom: f32) -> String {
    format!("{}%", (zoom * 100.).round() as i32)
}

/// What new pages start with: Settings › Preview. A page's own toolbar
/// changes its own zoom, appearance and viewport from there.
#[derive(Clone, Debug, PartialEq)]
pub struct PageDefaults {
    pub search: SearchEngine,
    pub zoom: f32,
    pub appearance: Appearance,
    pub viewport: Viewport,
}

impl Default for PageDefaults {
    fn default() -> Self {
        Self { search: SearchEngine::default(), zoom: 1.0, appearance: Appearance::System, viewport: Viewport::Fill }
    }
}

impl Global for PageDefaults {}

/// Sets what new pages start with and what the address field searches with.
pub fn set_page_defaults(defaults: PageDefaults, cx: &mut App) {
    cx.set_global(defaults);
}

/// What new pages start with.
pub fn page_defaults(cx: &App) -> PageDefaults {
    cx.try_global::<PageDefaults>().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_search_and_addresses_open() {
        let ddg = SearchEngine::DuckDuckGo;
        assert_eq!(resolve_address("3000", &ddg).unwrap().as_str(), "http://localhost:3000/");
        assert_eq!(resolve_address("example.com", &ddg).unwrap().as_str(), "https://example.com/");
        assert_eq!(resolve_address("rust gpui", &ddg).unwrap().as_str(), "https://duckduckgo.com/?q=rust+gpui");
        assert_eq!(resolve_address("todo", &SearchEngine::Google).unwrap().as_str(), "https://www.google.com/search?q=todo");
        assert_eq!(resolve_address("a&b=c", &ddg).unwrap().as_str(), "https://duckduckgo.com/?q=a%26b%3Dc");
        assert_eq!(resolve_address("  ", &ddg), Err(AddressError::Empty));
    }

    #[test]
    fn custom_templates_must_be_web_addresses_with_a_slot() {
        let custom = SearchEngine::Custom("https://s.example/find?term=%s&x=1".into());
        assert_eq!(custom.search_url("a b").unwrap().as_str(), "https://s.example/find?term=a+b&x=1");
        assert!(custom.is_valid());
        assert!(!SearchEngine::Custom("https://s.example/".into()).is_valid());
        assert!(!SearchEngine::Custom("javascript:%s".into()).is_valid());
        // An unusable template leaves the text an error, not a search.
        assert!(resolve_address("two words", &SearchEngine::Custom(String::new())).is_err());
        assert_eq!(SearchEngine::from_key("custom", "x"), Some(SearchEngine::Custom("x".into())));
        assert_eq!(SearchEngine::from_key("kagi", ""), Some(SearchEngine::Kagi));
        assert_eq!(SearchEngine::from_key("nope", ""), None);
    }

    #[test]
    fn zoom_steps_like_a_browser() {
        assert_eq!(step_zoom(1.0, true), 1.1);
        assert_eq!(step_zoom(1.0, false), 0.9);
        assert_eq!(step_zoom(2.0, true), 2.0);
        assert_eq!(step_zoom(0.25, false), 0.25);
        assert_eq!(step_zoom(1.05, true), 1.1, "between steps: the next one up");
        assert_eq!(zoom_label(0.67), "67%");
    }

    #[test]
    fn devices_turn_and_fit_the_panel() {
        let phone = Viewport::from_key("iphone-se", false);
        assert_eq!(phone.size(), Some((375, 667)));
        assert_eq!(phone.rotated().size(), Some((667, 375)));
        assert!(phone.rotated().is_landscape());
        assert_eq!(Viewport::from_key("nope", true), Viewport::Fill);
        assert_eq!(Viewport::Fill.rotated(), Viewport::Fill);
        assert_eq!(phone.label(), "iPhone SE · 375×667");
        // Fits inside, centered; never scaled up.
        assert_eq!(Viewport::fit(375., 667., (800., 1000.)), ((212.5, 166.5), 1.));
        let ((x, y), scale) = Viewport::fit(1000., 500., (500., 500.));
        assert_eq!((x, y, scale), (0., 125., 0.5));
    }

    #[test]
    fn layouts_zoom_and_fit_devices() {
        // Filling: a zoomed page lays out smaller and draws bigger.
        let fill = PageLayout::new((800., 600.), Viewport::Fill, 2.);
        assert_eq!((fill.css, fill.factor, fill.offset, fill.drawn), ((400, 300), 2., (0., 0.), (800., 600.)));
        assert_eq!(fill.to_css(100., 50.), (50., 25.));
        // A phone in a short panel: scaled down to fit, centered.
        let phone = PageLayout::new((800., 333.5), Viewport::from_key("iphone-se", false), 1.);
        assert_eq!(phone.css, (375, 667));
        assert_eq!(phone.factor, 0.5);
        assert_eq!(phone.drawn, (187.5, 333.5));
        assert_eq!(phone.offset, (306.25, 0.));
        assert_eq!(phone.to_css(306.25 + 10., 20.), (20., 40.));
        // Zoomed on a device: the device keeps its size, the page lays out smaller.
        let zoomed = PageLayout::new((2000., 2000.), Viewport::from_key("iphone-se", false), 1.25);
        assert_eq!(zoomed.css, (300, 534));
        assert_eq!(zoomed.drawn, (375., 667.));
        assert_eq!(PageLayout::new((10., 10.), Viewport::Fill, f32::NAN).factor, 1.);
    }

    #[test]
    fn freeform_sizes_stay_in_range_and_lay_out_like_a_device() {
        assert_eq!(Viewport::custom(10, 9000), Viewport::Custom { width: 200, height: 4096 });
        let free = Viewport::custom(900, 500);
        assert_eq!((free.key(), free.size(), free.device()), ("custom", Some((900, 500)), None));
        assert!(free.is_custom() && !Viewport::Fill.is_custom());
        assert_eq!(free.rotated().size(), Some((500, 900)));
        assert_eq!(free.label(), "Freeform · 900×500");
        // Bigger than the panel: scaled down to fit, as a device is.
        let layout = PageLayout::new((450., 1000.), free, 1.);
        assert_eq!((layout.css, layout.factor, layout.drawn), ((900, 500), 0.5, (450., 250.)));
    }

    #[test]
    fn appearance_keys_round_trip() {
        for appearance in Appearance::ALL {
            assert_eq!(Appearance::from_key(appearance.key()), Some(appearance));
        }
        assert_eq!(Appearance::System.media(), None);
        assert_eq!(Appearance::Dark.media(), Some("dark"));
    }
}
