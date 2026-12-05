//! Videos that play where they are: in a pull request's description, a
//! reply, a file's preview.
//!
//! The system decodes (`orbit_video`: AVFoundation, Media Foundation,
//! GStreamer) and plays the sound; this draws the frames and the controls.
//! A frame is copied off the UI thread and lands here through a channel, so
//! the window redraws only when there is a new picture: while the video
//! plays (and is on screen), or once after it opens or seeks (the poster,
//! the frame at the new place).
//!
//! * Play / pause (Space), a scrubber, the time, mute (M) and volume, ←/→
//!   five seconds back or forward. A click on the picture plays or pauses.
//! * Picture in picture plays it in the floating window the description
//!   used before (the system web view's player); Open in browser hands
//!   it to the browser.
//! * It pauses when it scrolls out of view or stops being drawn (the pull
//!   request closed), and stops when its view goes away.
//! * A video only reachable with the host's sign-in (a private
//!   repository's upload) is fetched first, by the forge with its own
//!   credentials, into a cache file that then plays like any other.
//!
//! Where the system has no backend (Linux without GStreamer) [`available`]
//! is false and callers keep their card that pops the video out.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_video::{Frame, Player, Source, State};

use crate::assets::Lucide;
use crate::t;
use crate::update::download::Progress;
use crate::ui::NamedTooltip as _;

/// How often the time and scrubber move while a video plays (a clock, not
/// an animation), and how often a loading one is looked at.
const TICK: Duration = Duration::from_millis(250);
/// ←/→ move this far.
const STEP: Duration = Duration::from_secs(5);
/// A playing video not drawn for this long (its view left the window)
/// pauses.
const UNSEEN: Duration = Duration::from_millis(1500);
/// The shape of the picture before the video says its own.
const DEFAULT_ASPECT: f32 = 16. / 9.;
/// The scrubber's scale: thousandths of the length.
const SCRUB_SCALE: f32 = 1000.;

/// Whether videos can play inside Orbit on this computer.
pub(crate) fn available() -> bool {
    orbit_video::available()
}

// ── State logic ──────────────────────────────────────────────────────────

/// `1:05`, or `1:02:03` past an hour.
pub(crate) fn clock(at: Duration) -> String {
    let s = at.as_secs();
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// `0:12 / 1:05`, or the position alone while the length is unknown.
pub(crate) fn time_label(at: Duration, length: Option<Duration>) -> String {
    match length {
        Some(length) => format!("{} / {}", clock(at.min(length)), clock(length)),
        None => clock(at),
    }
}

/// `at` moved by `step` forward (or back), kept inside the video.
pub(crate) fn nudge(at: Duration, step: Duration, forward: bool, length: Option<Duration>) -> Duration {
    if forward {
        let to = at + step;
        length.map_or(to, |l| to.min(l))
    } else {
        at.saturating_sub(step)
    }
}

/// The scrubber's value for `at`.
pub(crate) fn to_scrub(at: Duration, length: Option<Duration>) -> f32 {
    match length {
        Some(l) if !l.is_zero() => (at.as_secs_f64() / l.as_secs_f64() * f64::from(SCRUB_SCALE)).clamp(0., f64::from(SCRUB_SCALE)) as f32,
        _ => 0.,
    }
}

/// Where the scrubber's `value` points.
pub(crate) fn from_scrub(value: f32, length: Duration) -> Duration {
    length.mul_f64(f64::from(value.clamp(0., SCRUB_SCALE) / SCRUB_SCALE))
}

/// What a key does to a focused video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyCommand {
    Toggle,
    Back,
    Forward,
    Mute,
}

pub(crate) fn key_command(key: &str, modified: bool) -> Option<KeyCommand> {
    if modified {
        return None;
    }
    match key {
        "space" | "k" => Some(KeyCommand::Toggle),
        "left" => Some(KeyCommand::Back),
        "right" => Some(KeyCommand::Forward),
        "m" => Some(KeyCommand::Mute),
        _ => None,
    }
}

/// The largest rectangle of the frame's shape inside `area`, centred.
pub(crate) fn fit(frame: (u32, u32), area: Bounds<Pixels>) -> Bounds<Pixels> {
    let (w, h) = (frame.0.max(1) as f32, frame.1.max(1) as f32);
    let (aw, ah) = (f32::from(area.size.width), f32::from(area.size.height));
    let scale = (aw / w).min(ah / h);
    let (fw, fh) = (w * scale, h * scale);
    Bounds { origin: point(area.origin.x + px((aw - fw) / 2.), area.origin.y + px((ah - fh) / 2.)), size: size(px(fw), px(fh)) }
}

/// Where a video stands, for what the picture shows over it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// Not opened: it needs fetching first, which Play starts.
    Idle,
    Fetching,
    Video(State),
    Failed(String),
}

/// What the picture shows over the frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Overlay {
    None,
    /// The big Play button.
    Play,
    /// A spinner.
    Busy,
    Error(String),
}

pub(crate) fn overlay(status: &Status) -> Overlay {
    match status {
        Status::Idle | Status::Video(State::Paused | State::Ended) => Overlay::Play,
        Status::Fetching | Status::Video(State::Loading | State::Buffering) => Overlay::Busy,
        Status::Video(State::Playing) => Overlay::None,
        Status::Video(State::Failed(why)) | Status::Failed(why) => Overlay::Error(why.clone()),
    }
}

/// Whether the video is (about to be) playing.
pub(crate) fn is_playing(status: &Status) -> bool {
    matches!(status, Status::Video(State::Playing | State::Buffering))
}

/// Whether the clock should keep ticking: something is moving.
pub(crate) fn needs_tick(status: &Status) -> bool {
    matches!(status, Status::Fetching | Status::Video(State::Loading | State::Playing | State::Buffering))
}

/// Whether a playing video should pause: off screen, or not drawn lately.
pub(crate) fn should_pause_unseen(playing: bool, visible: bool, since_drawn: Option<Duration>) -> bool {
    playing && (!visible || since_drawn.is_none_or(|d| d > UNSEEN))
}

/// Why a video couldn't open, for people: a missing file by its name, not
/// the folder it was looked for in.
pub(crate) fn open_failure(err: &orbit_video::Error) -> String {
    match err {
        orbit_video::Error::BadSource(what) => format!("Orbit can’t find “{}”.", file_name(what)),
        other => file_names_only(&other.to_string()),
    }
}

/// The last part of a path (or the text itself, when it has none).
fn file_name(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or(path)
}

/// `text` with every absolute path in it cut to its file name: what the
/// system says about a video can name the cache folder it played from.
pub(crate) fn file_names_only(text: &str) -> String {
    let quotes: &[char] = &['“', '”', '"', '\'', '‘', '’', '(', ')', ','];
    text.split(' ')
        .map(|word| {
            let core = word.trim_matches(quotes);
            let lead = &word[..word.len() - word.trim_start_matches(quotes).len()];
            let tail = &word[word.trim_end_matches(quotes).len()..];
            let windows = core.len() > 2 && core.as_bytes()[1] == b':' && matches!(core.as_bytes()[2], b'\\' | b'/');
            let absolute = core.starts_with('/') || core.starts_with("file://") || windows;
            if absolute && core.trim_start_matches("file://").matches(['/', '\\']).count() > 1 {
                // A sentence's full stop stays outside the name.
                let (path, stop) = core.strip_suffix('.').map_or((core, ""), |p| (p, "."));
                format!("{lead}{}{stop}{tail}", file_name(path))
            } else {
                word.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `3.1 of 12 MB`, or what came so far.
pub(crate) fn progress_label(done: u64, total: Option<u64>) -> String {
    let mb = |b: u64| b as f64 / 1_000_000.;
    match total {
        Some(total) => format!("Downloading… {:.1} of {:.1} MB", mb(done), mb(total)),
        None => format!("Downloading… {:.1} MB", mb(done)),
    }
}

// ── The cache of fetched videos ─────────────────────────────────────────

/// The folder fetched videos are kept in: the system's cache folder.
fn cache_dir() -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        home.map(|h| h.join("Library/Caches"))
    } else if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| home.map(|h| h.join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("Orbit").join("videos")
}

/// The cache file for the video at `address`.
pub(crate) fn cache_path(address: &str) -> PathBuf {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(address.as_bytes());
    let name: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    let path = address.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    let ext = ["mp4", "mov", "webm", "m4v"].into_iter().find(|e| path.ends_with(&format!(".{e}"))).unwrap_or("mp4");
    cache_dir().join(format!("{name}.{ext}"))
}

/// The cached copy of `address`, when there is one.
pub(crate) fn cached(address: &str) -> Option<PathBuf> {
    let path = cache_path(address);
    path.is_file().then_some(path)
}

/// Keeps the cache under this size, dropping the oldest videos.
const CACHE_LIMIT: u64 = 2_000_000_000;

fn prune(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file().then(|| (meta.modified().unwrap_or(std::time::UNIX_EPOCH), meta.len(), e.path()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    for (_, len, path) in files {
        if total <= CACHE_LIMIT {
            break;
        }
        if path != keep && std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

/// Writes a previewed video's bytes (a file from a host, an attachment) to
/// a cache file the system's decoder reads: named by its content, so
/// opening it again reuses the file.
pub(crate) fn write_preview(bytes: &[u8], extension: &str) -> Result<PathBuf, String> {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(bytes);
    let name: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    let ext = if extension.is_empty() || !extension.chars().all(|c| c.is_ascii_alphanumeric()) { "mp4" } else { extension };
    let dir = cache_dir();
    let path = dir.join(format!("preview-{name}.{ext}"));
    if !path.is_file() {
        std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn’t keep the video to play it: {e}"))?;
        let part = path.with_extension("part");
        std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &path)).map_err(|e| format!("Couldn’t keep the video to play it: {e}"))?;
        prune(&dir, &path);
    }
    Ok(path)
}

/// Downloads `url` (a signed, sign-in-free address) into the cache file for
/// `address`, off the UI thread.
pub(crate) async fn download_to_cache(address: String, url: String, progress: Arc<Progress>) -> Result<PathBuf, String> {
    crate::update::download::on_thread("video download", move || {
        let dest = cache_path(&address);
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("Couldn’t keep the video: {e}"))?;
        }
        crate::update::download::download(&url, &dest, None, &progress)?;
        if let Some(dir) = dest.parent() {
            prune(dir, &dest);
        }
        Ok(dest)
    })
    .await
}

// ── Pop out ──────────────────────────────────────────────────────────────

/// Plays `address` in the picture-in-picture window (a web address), or
/// the system's player (a file); the browser where Orbit can't show pages.
pub(crate) fn pop_out(address: &str, name: &str, window: &mut Window, cx: &mut App) {
    let lower = address.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        cx.open_url(&format!("file://{}", address.strip_prefix("file://").unwrap_or(address)));
        return;
    }
    match crate::forge::media::playable(address).filter(|_| orbit_browser::embeds_pages(cx)) {
        Some(url) => {
            if crate::thread::preview_window::open(None, name, vec![url], 0, true, window.window_handle(), cx).is_none() {
                cx.open_url(address);
            }
        }
        None => cx.open_url(address),
    }
}

// ── The frame on screen ─────────────────────────────────────────────────

/// The newest frame, on the GPU: a texture updated in place (GPUI Fast),
/// else an image per frame.
#[derive(Default)]
struct Texture {
    #[cfg(feature = "fast")]
    dynamic: Option<(gpui_kit::DynamicTexture, (u32, u32))>,
    image: Option<Arc<RenderImage>>,
    /// Images replaced since the last paint, to drop from the sprite atlas.
    stale: Vec<Arc<RenderImage>>,
    size: Option<(u32, u32)>,
}

impl Texture {
    fn upload(&mut self, frame: Frame, window: &mut Window) {
        let (width, height) = (frame.width(), frame.height());
        self.size = Some((width, height));
        #[cfg(feature = "fast")]
        {
            let pixels = size(DevicePixels(width as i32), DevicePixels(height as i32));
            if let Some((texture, current)) = self.dynamic {
                if current == (width, height) {
                    let whole = Bounds { origin: point(DevicePixels(0), DevicePixels(0)), size: pixels };
                    // Refused while earlier uploads wait for a draw: this
                    // frame is skipped, the next one lands.
                    if let Err(err) = window.update_dynamic_texture(texture, whole, frame.bgra(), width * 4) {
                        log::trace!("video frame skipped: {err:#}");
                    }
                    return;
                }
                window.remove_dynamic_texture(texture);
                self.dynamic = None;
            }
            if self.image.is_none() {
                match window.create_dynamic_texture(pixels, frame.bgra(), width * 4) {
                    Ok(texture) => {
                        self.dynamic = Some((texture, (width, height)));
                        window.refresh();
                        return;
                    }
                    Err(err) => log::debug!("no dynamic texture for the video, drawing images: {err:#}"),
                }
            }
        }
        // GPUI images hold BGRA, which is what the frame is.
        let Some(buffer) = image::RgbaImage::from_raw(width, height, frame.into_bgra()) else { return };
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        if let Some(old) = self.image.replace(image) {
            self.stale.push(old);
        }
        window.refresh();
    }

    fn has_frame(&self) -> bool {
        #[cfg(feature = "fast")]
        if self.dynamic.is_some() {
            return true;
        }
        self.image.is_some()
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window) {
        for image in self.stale.drain(..) {
            let _ = window.drop_image(image);
        }
        let Some(frame) = self.size else { return };
        let at = fit(frame, bounds);
        #[cfg(feature = "fast")]
        if let Some((texture, _)) = self.dynamic {
            if let Err(err) = window.paint_dynamic_texture(at, texture) {
                log::debug!("painting the video: {err:#}");
            }
            return;
        }
        if let Some(image) = &self.image {
            let _ = window.paint_image(at, at, Default::default(), image.clone(), 0, false);
        }
    }

    fn release(&mut self) {
        #[cfg(feature = "fast")]
        if let Some((texture, _)) = self.dynamic.take() {
            texture.remove();
        }
        self.image = None;
    }
}

/// What the picture's element shares with the player.
#[derive(Default)]
struct Surface {
    texture: RefCell<Texture>,
    /// Inside the window's visible part when last drawn.
    visible: Cell<bool>,
    drawn: Cell<Option<Instant>>,
}

/// Draws the newest frame, fitted to the element (which takes the video's
/// shape, up to a height).
struct SurfaceElement {
    surface: Rc<Surface>,
    aspect: f32,
    max_height: Rems,
}

impl Element for SurfaceElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.aspect_ratio = Some(self.aspect);
        style.max_size.height = self.max_height.into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, _: &mut App) {
        let shown = window.content_mask().bounds.intersects(&bounds);
        self.surface.visible.set(shown);
        self.surface.drawn.set(Some(Instant::now()));
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, _: &mut App) {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            // Letterboxing is black whatever the theme, as in any player.
            window.paint_quad(fill(bounds, black()));
            self.surface.texture.borrow_mut().paint(bounds, window);
        });
    }
}

// ── The player ───────────────────────────────────────────────────────────

/// Gets a copy of the video to play from (the host's upload, with its
/// sign-in), reporting progress.
pub(crate) type Fetch = Rc<dyn Fn(Arc<Progress>, &mut App) -> Task<Result<PathBuf, String>>>;

/// What to play.
#[derive(Clone)]
pub(crate) struct VideoSpec {
    /// The web address or file path: what Pop out and Open use.
    address: String,
    name: String,
    /// A copy on this computer to play instead (a fetched upload).
    local: Option<PathBuf>,
    /// How to get that copy, on Play.
    fetch: Option<Fetch>,
}

impl VideoSpec {
    /// A web address (streamed) or a file.
    pub(crate) fn new(address: impl Into<String>, name: impl Into<String>) -> Self {
        Self { address: address.into(), name: name.into(), local: None, fetch: None }
    }

    /// Plays a copy fetched by `fetch` (kept in the cache), not the address.
    pub(crate) fn fetched(mut self, fetch: Fetch) -> Self {
        self.fetch = Some(fetch);
        self
    }

    fn is_web(&self) -> bool {
        let lower = self.address.to_ascii_lowercase();
        lower.starts_with("https://") || lower.starts_with("http://")
    }
}

enum Phase {
    /// Waiting for Play to fetch the video.
    Idle,
    Fetching(Arc<Progress>),
    Open(Player),
    Failed(String),
}

pub(crate) struct VideoPlayer {
    spec: VideoSpec,
    phase: Phase,
    surface: Rc<Surface>,
    focus: FocusHandle,
    scrub: Entity<SliderState>,
    volume: Entity<SliderState>,
    muted: bool,
    level: f32,
    /// The scrubber is being dragged: playback doesn't move it.
    scrubbing: bool,
    /// Play once open (Play pressed before the video was there).
    play_when_open: bool,
    /// The aspect of the picture, once known.
    aspect: Option<f32>,
    last_notify: Instant,
    frames: Option<Task<()>>,
    clock: Option<Task<()>>,
    fetching: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl VideoPlayer {
    pub(crate) fn new(spec: VideoSpec, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let scrub = cx.new(|_| SliderState::new().min(0.).max(SCRUB_SCALE).step(1.).default_value(0.));
        let volume = cx.new(|_| SliderState::new().min(0.).max(100.).step(1.).default_value(100.));
        let subscriptions = vec![
            cx.subscribe_in(&scrub, window, |this, _, event: &SliderEvent, _, cx| {
                let (value, done) = match event {
                    SliderEvent::Change(v) => (v.start(), false),
                    SliderEvent::Release(v) => (v.start(), true),
                };
                this.scrubbing = !done;
                if let Phase::Open(player) = &this.phase
                    && let Some(length) = player.duration()
                {
                    player.seek(from_scrub(value, length));
                }
                cx.notify();
            }),
            cx.subscribe_in(&volume, window, |this, _, event: &SliderEvent, _, cx| {
                let value = match event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.start(),
                };
                this.level = (value / 100.).clamp(0., 1.);
                this.muted = this.level == 0.;
                this.apply_sound();
                cx.notify();
            }),
        ];
        let mut this = Self {
            phase: Phase::Idle,
            surface: Rc::default(),
            focus: cx.focus_handle(),
            scrub,
            volume,
            muted: false,
            level: 1.,
            scrubbing: false,
            play_when_open: false,
            aspect: None,
            last_notify: Instant::now(),
            frames: None,
            clock: None,
            fetching: None,
            _subscriptions: subscriptions,
            spec,
        };
        if this.spec.fetch.is_some() && this.spec.local.is_none() {
            this.spec.local = cached(&this.spec.address);
        }
        // A web address or file opens at once (the poster); an upload that
        // needs fetching waits for Play, unless a copy is cached.
        match (&this.spec.local, &this.spec.fetch) {
            (Some(path), _) => this.open(Source::File(path.clone()), window, cx),
            (None, None) => this.open(Source::parse(&this.spec.address.clone()), window, cx),
            (None, Some(_)) => {}
        }
        this
    }

    fn status(&self) -> Status {
        match &self.phase {
            Phase::Idle => Status::Idle,
            Phase::Fetching(_) => Status::Fetching,
            Phase::Open(player) => Status::Video(player.state()),
            Phase::Failed(why) => Status::Failed(why.clone()),
        }
    }

    fn open(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let player = match Player::open(source) {
            Ok(player) => player,
            Err(err) => {
                self.phase = Phase::Failed(open_failure(&err));
                cx.notify();
                return;
            }
        };
        // New frames wake the task below; a frame still waiting to be
        // drawn needs no second wake-up.
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let pending = Arc::new(AtomicBool::new(false));
        let waiting = pending.clone();
        player.on_frame(move || {
            if !waiting.swap(true, Ordering::AcqRel) {
                let _ = tx.unbounded_send(());
            }
        });
        self.frames = Some(cx.spawn_in(window, async move |this, cx| {
            while rx.next().await.is_some() {
                pending.store(false, Ordering::Release);
                if this.update_in(cx, |this, window, cx| this.show_frame(window, cx)).is_err() {
                    break;
                }
            }
        }));
        self.phase = Phase::Open(player);
        self.apply_sound();
        if std::mem::take(&mut self.play_when_open) {
            self.play(cx);
        }
        self.start_clock(window, cx);
        cx.notify();
    }

    fn apply_sound(&self) {
        if let Phase::Open(player) = &self.phase {
            player.set_muted(self.muted);
            player.set_volume(self.level);
        }
    }

    /// Puts the newest frame on screen.
    fn show_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Open(player) = &self.phase else { return };
        let Some(frame) = player.take_frame() else { return };
        let aspect = frame.width() as f32 / frame.height().max(1) as f32;
        let reshaped = self.aspect.is_none_or(|a| (a - aspect).abs() > 0.01);
        self.aspect = Some(aspect);
        self.surface.texture.borrow_mut().upload(frame, window);
        if reshaped || self.last_notify.elapsed() >= TICK {
            self.sync_scrub(window, cx);
            cx.notify();
        }
    }

    fn sync_scrub(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scrubbing {
            return;
        }
        if let Phase::Open(player) = &self.phase {
            let value = to_scrub(player.position(), player.duration());
            self.scrub.update(cx, |s, cx| s.set_value(value, window, cx));
        }
        self.last_notify = Instant::now();
    }

    /// Looks at the video four times a second while something moves: the
    /// time, the end, a failure, a fetch's progress, scrolling away.
    fn start_clock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clock.is_some() {
            return;
        }
        self.clock = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let more = this
                    .update_in(cx, |this, window, cx| {
                        let status = this.status();
                        let since = this.surface.drawn.get().map(|at| at.elapsed());
                        if should_pause_unseen(is_playing(&status), this.surface.visible.get(), since) {
                            this.pause(cx);
                        }
                        this.sync_scrub(window, cx);
                        cx.notify();
                        let more = needs_tick(&this.status());
                        if !more {
                            this.clock = None;
                        }
                        more
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        }));
    }

    fn play(&mut self, cx: &mut Context<Self>) {
        if let Phase::Open(player) = &self.phase {
            player.play();
            // Drawn now, so the unseen check counts from here.
            self.surface.drawn.set(Some(Instant::now()));
            self.surface.visible.set(true);
        }
        cx.notify();
    }

    fn pause(&mut self, cx: &mut Context<Self>) {
        if let Phase::Open(player) = &self.phase {
            player.pause();
        }
        cx.notify();
    }

    /// Play / pause; Play on an upload not fetched yet fetches it first.
    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.phase {
            Phase::Open(player) => {
                if is_playing(&Status::Video(player.state())) {
                    self.pause(cx);
                } else {
                    self.play(cx);
                    self.start_clock(window, cx);
                }
            }
            Phase::Idle => self.fetch(window, cx),
            Phase::Fetching(_) => {}
            Phase::Failed(_) => {
                // Try again from the start.
                self.play_when_open = true;
                self.phase = Phase::Idle;
                match (self.spec.local.clone().filter(|p| p.is_file()), self.spec.fetch.is_some()) {
                    (Some(path), _) => self.open(Source::File(path), window, cx),
                    (None, true) => self.fetch(window, cx),
                    (None, false) => self.open(Source::parse(&self.spec.address.clone()), window, cx),
                }
            }
        }
    }

    fn fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fetch) = self.spec.fetch.clone() else { return };
        let progress = Progress::new();
        let task = fetch(progress.clone(), cx);
        self.phase = Phase::Fetching(progress);
        self.play_when_open = true;
        self.fetching = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.fetching = None;
                match result {
                    Ok(path) => {
                        this.spec.local = Some(path.clone());
                        this.open(Source::File(path), window, cx);
                    }
                    Err(why) => {
                        this.phase = Phase::Failed(why);
                        cx.notify();
                    }
                }
            });
        }));
        self.start_clock(window, cx);
        cx.notify();
    }

    fn seek_by(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Phase::Open(player) = &self.phase {
            player.seek(nudge(player.position(), STEP, forward, player.duration()));
            self.sync_scrub(window, cx);
            cx.notify();
        }
    }

    fn toggle_mute(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        if !self.muted && self.level == 0. {
            self.level = 1.;
        }
        let shown = if self.muted { 0. } else { self.level * 100. };
        self.volume.update(cx, |s, cx| s.set_value(shown, window, cx));
        self.apply_sound();
        cx.notify();
    }

    fn pop_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pause(cx);
        // A fetched upload's web address would ask for the host's sign-in
        // in the window: its copy plays in the system's player instead.
        let address = match (&self.spec.local, self.spec.fetch.is_some()) {
            (Some(path), true) => path.display().to_string(),
            _ => self.spec.address.clone(),
        };
        pop_out(&address, &self.spec.name, window, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        let Some(command) = key_command(&event.keystroke.key, m.control || m.platform || m.alt || m.function) else { return };
        match command {
            KeyCommand::Toggle => self.toggle(window, cx),
            KeyCommand::Back => self.seek_by(false, window, cx),
            KeyCommand::Forward => self.seek_by(true, window, cx),
            KeyCommand::Mute => self.toggle_mute(window, cx),
        }
        cx.stop_propagation();
    }

    fn render_overlay(&self, status: &Status, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let cover = || div().absolute().inset_0().flex().items_center().justify_center();
        match overlay(status) {
            Overlay::None => None,
            Overlay::Play => Some(
                cover()
                    .child(
                        div()
                            .size(rems(3.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme.background.opacity(0.85))
                            .border_1()
                            .border_color(theme.border)
                            .child(Icon::new(Lucide::Play).text_color(theme.foreground)),
                    )
                    .into_any_element(),
            ),
            Overlay::Busy => {
                let label = match &self.phase {
                    Phase::Fetching(progress) => {
                        let (done, total) = progress.read();
                        Some(progress_label(done, total))
                    }
                    _ => None,
                };
                Some(
                    cover()
                        .child(
                            v_flex()
                                .gap_2()
                                .items_center()
                                .px_3()
                                .py_2()
                                .rounded(theme.radius)
                                .bg(theme.background.opacity(0.85))
                                .child(Spinner::new())
                                .when_some(label, |el, label| el.child(div().text_xs().text_color(theme.muted_foreground).child(label))),
                        )
                        .into_any_element(),
                )
            }
            Overlay::Error(why) => Some(
                // Inset from the picture's edges and no wider than it, so
                // the message wraps instead of running out of the picture.
                cover()
                    .p_3()
                    .child(
                        v_flex()
                            .max_w_full()
                            .gap_2()
                            .items_center()
                            .px_4()
                            .py_3()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.popover)
                            .text_color(theme.popover_foreground)
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(Icon::new(Lucide::TriangleAlert).small().text_color(theme.danger))
                                    .child("Couldn’t play the video"),
                            )
                            .child(div().text_sm().text_center().text_color(theme.muted_foreground).child(file_names_only(&why)))
                            .child(Button::new("video-retry").small().label("Try again").on_click(cx.listener(|this, _, window, cx| {
                                // The picture under the button retries on a click too.
                                cx.stop_propagation();
                                this.toggle(window, cx);
                            }))),
                    )
                    .into_any_element(),
            ),
        }
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.surface.texture.borrow_mut().release();
        if let Phase::Fetching(progress) = &self.phase {
            progress.cancel();
        }
    }
}

impl Focusable for VideoPlayer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for VideoPlayer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let ring = theme.ring;
        let status = self.status();
        let playing = is_playing(&status);
        let (at, length) = match &self.phase {
            Phase::Open(player) => (player.position(), player.duration()),
            _ => (Duration::ZERO, None),
        };
        let seekable = length.is_some_and(|l| !l.is_zero());
        // After a failure only opening it elsewhere still works: the rest
        // of the bar rests, so it doesn't offer what can't happen.
        let failed = matches!(overlay(&status), Overlay::Error(_));
        // A tall video capped at the height narrows its element: center it
        // on black across the full width, as any player letterboxes.
        let picture = div()
            .id("video-picture")
            .relative()
            .w_full()
            .flex()
            .justify_center()
            .bg(black())
            .on_click(cx.listener(|this, _, window, cx| {
                this.focus.focus(window, cx);
                this.toggle(window, cx);
            }))
            .child(SurfaceElement { surface: self.surface.clone(), aspect: self.aspect.unwrap_or(DEFAULT_ASPECT), max_height: rems(27.) })
            .when(!self.surface.texture.borrow().has_frame() && !matches!(overlay(&status), Overlay::Error(_)), |el| {
                // No picture yet: the name on the video's own black, in
                // white whatever the theme (a failure names the video in
                // its own message instead).
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .p_2()
                        .text_xs()
                        .text_color(white().opacity(0.7))
                        .truncate()
                        .max_w_full()
                        .child(self.spec.name.clone()),
                )
            })
            .children(self.render_overlay(&status, cx));
        let mute_label = if self.muted { "Unmute (M)" } else { "Mute (M)" };
        let open_label = if self.spec.is_web() { t!("video.open_in_browser") } else { t!("video.open_in_player") };
        let controls = h_flex()
            .gap_1()
            .px_1()
            .py_0p5()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                Button::new("video-toggle")
                    .ghost()
                    .xsmall()
                    .icon(if playing { Lucide::Pause } else { Lucide::Play })
                    .disabled(failed)
                    .named_tooltip(if playing { "Pause (Space)" } else { "Play (Space)" })
                    .on_click(cx.listener(|this, _, window, cx| this.toggle(window, cx))),
            )
            .when(!failed, |el| el.child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(time_label(at, length))))
            .child(div().flex_1().min_w(rems(4.)).px_1().child(resting(Slider::new(&self.scrub).disabled(!seekable || failed), !seekable || failed, &theme).accessibility_label("Position")))
            .child(
                Button::new("video-mute")
                    .ghost()
                    .xsmall()
                    .icon(if self.muted { Lucide::VolumeX } else { Lucide::Volume2 })
                    .disabled(failed)
                    .named_tooltip(mute_label)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_mute(window, cx))),
            )
            .child(div().flex_none().w(rems(4.)).px_1().child(resting(Slider::new(&self.volume).disabled(failed), failed, &theme).accessibility_label("Volume")))
            .child(
                Button::new("video-pop-out")
                    .ghost()
                    .xsmall()
                    .icon(Lucide::PictureInPicture2)
                    .disabled(failed)
                    .named_tooltip(t!("video.picture_in_picture"))
                    .on_click(cx.listener(|this, _, window, cx| this.pop_out(window, cx))),
            )
            .child({
                let address = self.spec.address.clone();
                Button::new("video-open")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ExternalLink)
                    .named_tooltip(open_label)
                    .on_click(move |_, _, cx| {
                        let lower = address.to_ascii_lowercase();
                        if lower.starts_with("https://") || lower.starts_with("http://") {
                            cx.open_url(&address);
                        } else {
                            cx.open_url(&format!("file://{address}"));
                        }
                    })
            });
        v_flex()
            .id("video")
            .key_context("Video")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .w_full()
            .max_w(rems(48.))
            .rounded(theme.radius)
            // The hairline every bordered surface has; the ring only for
            // keyboard focus (a click focuses the player for its keys, and
            // leaves no ring behind).
            .border_1()
            .border_color(theme.border)
            .focus_visible(move |style| style.border_color(ring))
            .overflow_hidden()
            .child(picture)
            .child(controls)
    }
}

/// A video played where it is. The player lives as long as this element is
/// drawn in consecutive frames: a closed pull request stops its videos.
#[derive(IntoElement)]
pub(crate) struct InlineVideo {
    id: ElementId,
    spec: VideoSpec,
}

impl InlineVideo {
    pub(crate) fn new(id: impl Into<ElementId>, spec: VideoSpec) -> Self {
        Self { id: id.into(), spec }
    }
}

/// Holds the player for the element (the keyed state re-renders its owner
/// on change; the player's own redraws stay its own).
struct Held(Entity<VideoPlayer>);

impl RenderOnce for InlineVideo {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let spec = self.spec;
        let held = window.use_keyed_state(self.id, cx, move |window, cx| Held(cx.new(|cx| VideoPlayer::new(spec, window, cx))));
        held.read(cx).0.clone()
    }
}

/// A slider that can't be moved draws in the muted color, not the accent,
/// so it reads as resting with the buttons beside it.
fn resting(slider: Slider, disabled: bool, theme: &gpui_kit::component::Theme) -> Slider {
    if disabled { slider.bg(theme.muted_foreground.opacity(0.5)).text_color(theme.muted_foreground) } else { slider }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::{Bounds, point, px, size};
    use orbit_video::State;

    use super::{
        CACHE_LIMIT, KeyCommand, Overlay, STEP, Status, cache_path, clock, file_names_only, fit, from_scrub, is_playing, key_command, needs_tick, nudge, open_failure, overlay,
        progress_label, prune, should_pause_unseen, time_label, to_scrub,
    };

    #[test]
    fn the_time_reads_like_a_player_s() {
        assert_eq!(clock(Duration::from_secs(65)), "1:05");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(time_label(Duration::from_secs(12), Some(Duration::from_secs(65))), "0:12 / 1:05");
        // Past the end (a rounding at the last frame) reads as the end.
        assert_eq!(time_label(Duration::from_secs(70), Some(Duration::from_secs(65))), "1:05 / 1:05");
        assert_eq!(time_label(Duration::from_secs(3), None), "0:03");
    }

    #[test]
    fn arrows_step_five_seconds_inside_the_video() {
        let length = Some(Duration::from_secs(12));
        assert_eq!(nudge(Duration::from_secs(3), STEP, false, length), Duration::ZERO);
        assert_eq!(nudge(Duration::from_secs(3), STEP, true, length), Duration::from_secs(8));
        assert_eq!(nudge(Duration::from_secs(10), STEP, true, length), Duration::from_secs(12));
        assert_eq!(nudge(Duration::from_secs(10), STEP, true, None), Duration::from_secs(15));
    }

    #[test]
    fn the_scrubber_maps_to_the_length() {
        let length = Duration::from_secs(10);
        assert_eq!(to_scrub(Duration::from_secs(5), Some(length)), 500.);
        assert_eq!(to_scrub(Duration::from_secs(20), Some(length)), 1000.);
        assert_eq!(to_scrub(Duration::from_secs(5), None), 0.);
        assert_eq!(from_scrub(250., length), Duration::from_millis(2500));
        assert_eq!(from_scrub(2000., length), length);
    }

    #[test]
    fn keys_play_seek_and_mute() {
        assert_eq!(key_command("space", false), Some(KeyCommand::Toggle));
        assert_eq!(key_command("left", false), Some(KeyCommand::Back));
        assert_eq!(key_command("right", false), Some(KeyCommand::Forward));
        assert_eq!(key_command("m", false), Some(KeyCommand::Mute));
        // ⌘← and friends are the app's, not the video's.
        assert_eq!(key_command("left", true), None);
        assert_eq!(key_command("x", false), None);
    }

    #[test]
    fn frames_fit_the_picture_without_stretching() {
        let area = Bounds { origin: point(px(10.), px(20.)), size: size(px(400.), px(300.)) };
        // Wide: full width, bars above and below.
        let wide = fit((1920, 1080), area);
        assert_eq!(wide.size.width, px(400.));
        assert_eq!(wide.size.height, px(225.));
        assert_eq!(wide.origin, point(px(10.), px(57.5)));
        // Tall: full height, bars at the sides.
        let tall = fit((1080, 1920), area);
        assert_eq!(tall.size.height, px(300.));
        assert_eq!(tall.origin.x, px(10.) + (px(400.) - tall.size.width) / 2.);
    }

    #[test]
    fn the_picture_says_what_the_video_is_doing() {
        assert_eq!(overlay(&Status::Idle), Overlay::Play);
        assert_eq!(overlay(&Status::Video(State::Paused)), Overlay::Play);
        assert_eq!(overlay(&Status::Video(State::Ended)), Overlay::Play);
        assert_eq!(overlay(&Status::Fetching), Overlay::Busy);
        assert_eq!(overlay(&Status::Video(State::Loading)), Overlay::Busy);
        assert_eq!(overlay(&Status::Video(State::Playing)), Overlay::None);
        assert_eq!(overlay(&Status::Failed("no".into())), Overlay::Error("no".into()));
        assert!(is_playing(&Status::Video(State::Buffering)));
        assert!(!is_playing(&Status::Video(State::Paused)));
    }

    #[test]
    fn a_failure_names_the_file_not_its_folder() {
        let missing = orbit_video::Error::BadSource("/private/tmp/x/scratchpad/shop/clips/demo.mp4".into());
        assert_eq!(open_failure(&missing), "Orbit can’t find “demo.mp4”.");
        assert_eq!(file_names_only("Could not open file /Users/me/Library/Caches/Orbit/videos/ab12.mp4 for reading."), "Could not open file ab12.mp4 for reading.");
        assert_eq!(file_names_only("“C:\\Users\\me\\clip.mov” is damaged."), "“clip.mov” is damaged.");
        assert_eq!(file_names_only("Ends at /tmp/a/b.webm."), "Ends at b.webm.");
        // Words that only look like paths stay as they are.
        assert_eq!(file_names_only("Play/pause and 1/2 speed, /etc"), "Play/pause and 1/2 speed, /etc");
    }

    #[test]
    fn the_clock_runs_only_while_something_moves() {
        assert!(needs_tick(&Status::Fetching));
        assert!(needs_tick(&Status::Video(State::Playing)));
        assert!(needs_tick(&Status::Video(State::Loading)));
        assert!(!needs_tick(&Status::Video(State::Paused)));
        assert!(!needs_tick(&Status::Video(State::Ended)));
        assert!(!needs_tick(&Status::Idle));
        assert!(!needs_tick(&Status::Failed(String::new())));
    }

    #[test]
    fn a_video_out_of_sight_pauses() {
        let now = Some(Duration::from_millis(10));
        assert!(!should_pause_unseen(true, true, now));
        assert!(should_pause_unseen(true, false, now), "scrolled away");
        assert!(should_pause_unseen(true, true, Some(Duration::from_secs(3))), "not drawn any more");
        assert!(should_pause_unseen(true, true, None));
        assert!(!should_pause_unseen(false, false, now), "paused already");
    }

    #[test]
    fn fetched_videos_are_cached_by_address() {
        let a = cache_path("https://github.com/user-attachments/assets/1");
        assert_eq!(a, cache_path("https://github.com/user-attachments/assets/1"));
        assert_ne!(a, cache_path("https://github.com/user-attachments/assets/2"));
        assert_eq!(a.extension().and_then(|e| e.to_str()), Some("mp4"));
        assert_eq!(cache_path("https://x.example/clip.MOV?sig=1").extension().and_then(|e| e.to_str()), Some("mov"));
        assert_eq!(progress_label(3_100_000, Some(12_000_000)), "Downloading… 3.1 of 12.0 MB");
    }

    #[test]
    fn the_cache_drops_its_oldest_videos_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        // Sparse files: sizes without the bytes.
        let make = |name: &str, len: u64| {
            let path = dir.path().join(name);
            std::fs::File::create(&path).unwrap().set_len(len).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            path
        };
        let old = make("old.mp4", CACHE_LIMIT / 2);
        let mid = make("mid.mp4", CACHE_LIMIT / 2);
        let new = make("new.mp4", CACHE_LIMIT / 2);
        prune(dir.path(), &new);
        assert!(!old.exists());
        assert!(mid.exists() && new.exists());
    }
}
