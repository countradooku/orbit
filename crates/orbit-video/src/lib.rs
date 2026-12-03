//! Video playback with the operating system's decoder: Orbit draws the
//! frames, the system plays the sound.
//!
//! * macOS: AVFoundation. `AVPlayer` plays (sound included) and an
//!   `AVPlayerItemVideoOutput` hands out BGRA pixel buffers.
//! * Windows: Media Foundation's `IMFMediaEngine` in frame-server mode;
//!   `TransferVideoFrame` copies each frame into a WIC bitmap.
//! * Linux: GStreamer's `playbin` with an `appsink`, behind the `gstreamer`
//!   feature. Without it, or without GStreamer installed, [`available`] is
//!   false and the caller shows the video some other way.
//!
//! Frames are copied off the UI thread: a pump thread (macOS), the media
//! engine's own thread (Windows) or GStreamer's streaming thread (Linux)
//! puts the newest one in a slot, and [`Player::take_frame`] takes it
//! without blocking. [`Player::on_frame`] says when one arrived, so a UI
//! redraws only when there is something new to draw.
//!
//! A [`Player`] stays on the thread that opened it: on macOS that must be
//! the main thread (AVPlayer is main-thread-only), which in a GPUI app is
//! the UI thread.

use std::marker::PhantomData;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod backend;

#[cfg(windows)]
#[path = "windows.rs"]
mod backend;

#[cfg(all(target_os = "linux", feature = "gstreamer"))]
#[path = "gst.rs"]
mod backend;

#[cfg(not(any(target_os = "macos", windows, all(target_os = "linux", feature = "gstreamer"))))]
#[path = "unsupported.rs"]
mod backend;

/// What to play.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// An `http(s)` address, streamed.
    Url(String),
    /// A file on this computer.
    File(PathBuf),
}

impl Source {
    /// A file path, or a `file://` or web address.
    pub fn parse(text: &str) -> Source {
        let lower = text.trim().to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            Source::Url(text.trim().to_owned())
        } else {
            let path = text.trim();
            Source::File(PathBuf::from(path.strip_prefix("file://").unwrap_or(path)))
        }
    }
}

/// Why a video can't be played.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// This build or computer has no video backend (Linux without
    /// GStreamer).
    Unsupported,
    /// The player was opened off the thread it must live on.
    WrongThread,
    /// The address or path can't be read as one.
    BadSource(String),
    /// The system refused: its own words.
    Backend(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unsupported => f.write_str("Videos can’t play inside Orbit on this computer."),
            Error::WrongThread => f.write_str("The video player was opened off the main thread."),
            Error::BadSource(what) => write!(f, "“{what}” isn’t a video address or file."),
            Error::Backend(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

/// Where playback stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Opening: reading the file's header or the first bytes of a stream.
    Loading,
    /// Ready, not playing (also before the first Play).
    Paused,
    Playing,
    /// Asked to play, waiting for data.
    Buffering,
    /// Played to the end; Play starts over.
    Ended,
    /// The video can't be played: the system's words.
    Failed(String),
}

/// One decoded picture: tightly packed BGRA rows, `width * 4` bytes each,
/// opaque (alpha 255) — the byte order GPUI's images and textures take.
#[derive(Clone)]
pub struct Frame {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    time: Duration,
}

impl Frame {
    /// A frame from tightly packed BGRA rows; `None` when the length
    /// doesn't match the size.
    pub fn new(width: u32, height: u32, bgra: Vec<u8>, time: Duration) -> Option<Frame> {
        (width > 0 && height > 0 && bgra.len() == width as usize * height as usize * 4).then_some(Frame { width, height, bgra, time })
    }

    /// Copies a frame from rows `stride` bytes apart (a decoder's buffer,
    /// which may pad each row).
    pub fn from_rows(width: u32, height: u32, stride: usize, data: &[u8], time: Duration) -> Option<Frame> {
        let row = width as usize * 4;
        if width == 0 || height == 0 || stride < row || data.len() < stride * (height as usize - 1) + row {
            return None;
        }
        let mut bgra = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            bgra.extend_from_slice(&data[y * stride..y * stride + row]);
        }
        Some(Frame { width, height, bgra, time })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// The pixels, `width * 4` bytes per row.
    pub fn bgra(&self) -> &[u8] {
        &self.bgra
    }

    /// Hands the pixels over without copying them.
    pub fn into_bgra(self) -> Vec<u8> {
        self.bgra
    }

    /// Where in the video the frame is shown.
    pub fn time(&self) -> Duration {
        self.time
    }
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame").field("width", &self.width).field("height", &self.height).field("time", &self.time).finish()
    }
}

type Waker = Arc<dyn Fn() + Send + Sync>;

/// The newest frame, shared between the decoding side and the player.
#[derive(Default)]
pub(crate) struct Slot {
    latest: Mutex<Option<Frame>>,
    waker: Mutex<Option<Waker>>,
}

impl Slot {
    /// Keeps `frame` (dropping an older one nobody took) and says so.
    pub(crate) fn put(&self, frame: Frame) {
        *self.latest.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame);
        let waker = self.waker.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(waker) = waker {
            waker();
        }
    }

    fn take(&self) -> Option<Frame> {
        self.latest.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn set_waker(&self, waker: Option<Waker>) {
        *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = waker;
    }
}

/// Whether videos can play inside the app on this computer: always on
/// macOS and Windows; on Linux, with the `gstreamer` feature and GStreamer
/// installed.
pub fn available() -> bool {
    backend::available()
}

/// One video. Dropping it stops playback and frees the decoder.
pub struct Player {
    inner: backend::Backend,
    slot: Arc<Slot>,
    /// Stays on the thread that opened it (AVPlayer is main-thread-only).
    _thread: PhantomData<*const ()>,
}

impl Player {
    /// Opens `source`, paused at the start. Loading goes on in the
    /// background: [`Player::state`] is `Loading` until the header is read,
    /// and the first frame (a poster) arrives through [`Player::take_frame`]
    /// without playing.
    pub fn open(source: Source) -> Result<Player, Error> {
        if let Source::File(path) = &source
            && !path.is_file()
        {
            return Err(Error::BadSource(path.display().to_string()));
        }
        let slot = Arc::new(Slot::default());
        let inner = backend::Backend::open(&source, slot.clone()).inspect_err(|e| log::debug!("video: can't open {source:?}: {e}"))?;
        Ok(Player { inner, slot, _thread: PhantomData })
    }

    /// Plays from where it is; from the start once it ended.
    pub fn play(&self) {
        self.inner.play();
    }

    pub fn pause(&self) {
        self.inner.pause();
    }

    /// Jumps to `to` (clamped to the length); a paused video shows the frame
    /// there.
    pub fn seek(&self, to: Duration) {
        let to = match self.duration() {
            Some(length) => to.min(length),
            None => to,
        };
        self.inner.seek(to);
    }

    pub fn set_muted(&self, muted: bool) {
        self.inner.set_muted(muted);
    }

    /// 0 (silent) to 1 (full).
    pub fn set_volume(&self, volume: f32) {
        self.inner.set_volume(volume.clamp(0., 1.));
    }

    /// The video's length, once known (a live stream has none).
    pub fn duration(&self) -> Option<Duration> {
        self.inner.duration()
    }

    /// Where playback is.
    pub fn position(&self) -> Duration {
        self.inner.position()
    }

    pub fn state(&self) -> State {
        self.inner.state()
    }

    /// The picture's size in pixels, once known.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.inner.size()
    }

    /// The newest frame decoded since the last call, if any. Never blocks.
    pub fn take_frame(&self) -> Option<Frame> {
        self.slot.take()
    }

    /// Calls `wake` (on a decoding thread) each time a frame arrives; keep it
    /// cheap, e.g. a channel send. Replaces the previous one.
    pub fn on_frame(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.slot.set_waker(Some(Arc::new(wake)));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.slot.set_waker(None);
    }
}

/// Seconds as a [`Duration`], or `None` for NaN, infinite or negative.
#[allow(dead_code)]
pub(crate) fn seconds(value: f64) -> Option<Duration> {
    (value.is_finite() && value >= 0.).then(|| Duration::from_secs_f64(value))
}

#[cfg(test)]
mod tests {
    use super::{Frame, Slot, Source};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn sources_are_addresses_or_files() {
        assert_eq!(Source::parse("https://x.com/a.mp4"), Source::Url("https://x.com/a.mp4".into()));
        assert_eq!(Source::parse("file:///tmp/a.mov"), Source::File("/tmp/a.mov".into()));
        assert_eq!(Source::parse("/tmp/a.mov"), Source::File("/tmp/a.mov".into()));
    }

    #[test]
    fn padded_rows_are_packed() {
        // 2×2, rows padded to 12 bytes.
        let data: Vec<u8> = (0..24).collect();
        let frame = Frame::from_rows(2, 2, 12, &data, Duration::ZERO).unwrap();
        assert_eq!(frame.bgra(), &[0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19]);
        assert!(Frame::from_rows(2, 2, 4, &data, Duration::ZERO).is_none());
        assert!(Frame::new(2, 2, vec![0; 15], Duration::ZERO).is_none());
    }

    #[test]
    fn the_slot_keeps_the_newest_frame_and_wakes() {
        let slot = Slot::default();
        let woken = Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        slot.set_waker(Some(Arc::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        })));
        let frame = |ms| Frame::new(1, 1, vec![0; 4], Duration::from_millis(ms)).unwrap();
        slot.put(frame(1));
        slot.put(frame(2));
        assert_eq!(woken.load(Ordering::Relaxed), 2);
        assert_eq!(slot.take().map(|f| f.time()), Some(Duration::from_millis(2)));
        assert!(slot.take().is_none());
    }
}
