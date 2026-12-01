//! Screencast frames: decoded off the UI thread, newest first.
//!
//! Chrome sends a JPEG per compositor frame and waits for an acknowledgement
//! before the next. The pipe's reading thread acknowledges at once and drops
//! the encoded frame in a one-frame slot; a decoder thread per page turns the
//! newest into BGRA pixels (what GPUI draws) and wakes the UI. Frames that
//! arrive while one is decoding replace each other, so a slow moment costs
//! frames, never latency.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use base64::Engine as _;
use futures::channel::mpsc::UnboundedSender;
use serde_json::Value;

/// What Chrome says about a frame (`Page.ScreencastFrameMetadata`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FrameMetadata {
    /// The page's size in CSS pixels.
    pub css_width: f32,
    pub css_height: f32,
    /// Where the page is scrolled, in CSS pixels.
    pub scroll_x: f32,
    pub scroll_y: f32,
    /// When Chrome swapped the frame, in seconds since the epoch.
    pub timestamp: f64,
}

impl FrameMetadata {
    pub(crate) fn parse(metadata: &Value) -> Self {
        let number = |key: &str| metadata.get(key).and_then(Value::as_f64).unwrap_or_default();
        Self {
            css_width: number("deviceWidth") as f32,
            css_height: number("deviceHeight") as f32,
            scroll_x: number("scrollOffsetX") as f32,
            scroll_y: number("scrollOffsetY") as f32,
            timestamp: number("timestamp"),
        }
    }

    /// Whether a `width`×`height` frame shows the page undistorted: as many
    /// pixels per CSS pixel across as down (to a pixel of rounding). While a
    /// page's window moves to a screen of another scale, Chrome sends a
    /// frame or two that don't, which would draw stretched.
    ///
    /// The scale is read off the longer side, where rounding matters least,
    /// and the shorter side must be within two pixels of what it gives: read
    /// the other way round, a wide and short page at a fractional scale
    /// would never fit.
    pub(crate) fn fits(&self, width: u32, height: u32) -> bool {
        if self.css_width <= 0. || self.css_height <= 0. {
            return true;
        }
        let (long, long_css, short, short_css) = if self.css_width >= self.css_height {
            (width, self.css_width, height, self.css_height)
        } else {
            (height, self.css_height, width, self.css_width)
        };
        let scale = long as f32 / long_css;
        (short as f32 - short_css * scale).abs() <= 2.
    }
}

/// A decoded frame: BGRA rows, tightly packed.
pub(crate) struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub metadata: FrameMetadata,
    /// When the pipe delivered it and when it was decoded, for latency stats.
    pub received: Instant,
    pub decoded: Instant,
}

struct Encoded {
    base64: String,
    metadata: FrameMetadata,
    received: Instant,
}

#[derive(Default)]
struct Slots {
    encoded: Option<Encoded>,
    decoded: Option<Frame>,
    /// Whether the UI was woken for the decoded frame and hasn't taken it.
    woken: bool,
    closed: bool,
}

/// The frames of one page, shared by the pipe thread, the decoder and the UI.
pub(crate) struct Frames {
    /// Frames received so far.
    received: std::sync::atomic::AtomicU64,
    slots: Mutex<Slots>,
    ready: Condvar,
    wake: UnboundedSender<()>,
}

impl Frames {
    /// Starts a decoder thread; `wake` gets a message whenever a decoded
    /// frame waits in [`Frames::take`].
    pub(crate) fn start(wake: UnboundedSender<()>) -> Arc<Self> {
        let frames = Arc::new(Self { received: Default::default(), slots: Mutex::default(), ready: Condvar::new(), wake });
        let decoder = frames.clone();
        std::thread::Builder::new()
            .name("orbit-chrome-frames".into())
            .spawn(move || decoder.decode_loop())
            .map(drop)
            .unwrap_or_else(|err| log::warn!("no frame decoder: {err}"));
        frames
    }

    /// A frame arrived (on the pipe thread): it replaces any not yet decoded.
    pub(crate) fn push(&self, base64: String, metadata: FrameMetadata) {
        self.received.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut slots = self.lock();
        if slots.closed {
            return;
        }
        slots.encoded = Some(Encoded { base64, metadata, received: Instant::now() });
        self.ready.notify_one();
    }

    /// How many frames Chrome has sent.
    pub(crate) fn received(&self) -> u64 {
        self.received.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The newest decoded frame, once.
    pub(crate) fn take(&self) -> Option<Frame> {
        let mut slots = self.lock();
        slots.woken = false;
        slots.decoded.take()
    }

    /// Stops the decoder.
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_one();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn decode_loop(&self) {
        loop {
            let encoded = {
                let mut slots = self.lock();
                loop {
                    if slots.closed {
                        return;
                    }
                    if let Some(encoded) = slots.encoded.take() {
                        break encoded;
                    }
                    slots = self.ready.wait(slots).unwrap_or_else(|e| e.into_inner());
                }
            };
            let frame = match decode(&encoded.base64) {
                Ok((width, height, bgra)) => Frame {
                    width,
                    height,
                    bgra,
                    metadata: encoded.metadata,
                    received: encoded.received,
                    decoded: Instant::now(),
                },
                Err(err) => {
                    log::debug!("dropping a screencast frame: {err}");
                    continue;
                }
            };
            let wake = {
                let mut slots = self.lock();
                slots.decoded = Some(frame);
                !std::mem::replace(&mut slots.woken, true)
            };
            if wake && self.wake.unbounded_send(()).is_err() {
                return;
            }
        }
    }
}

/// A base64 JPEG as BGRA pixels.
pub(crate) fn decode(base64: &str) -> anyhow::Result<(u32, u32, Vec<u8>)> {
    let jpeg = base64::engine::general_purpose::STANDARD.decode(base64)?;
    decode_jpeg(&jpeg)
}

/// A JPEG as BGRA pixels.
pub(crate) fn decode_jpeg(jpeg: &[u8]) -> anyhow::Result<(u32, u32, Vec<u8>)> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let bgra = decoder.decode().map_err(|err| anyhow::anyhow!("{err:?}"))?;
    let (width, height) = decoder.dimensions().ok_or_else(|| anyhow::anyhow!("no dimensions"))?;
    Ok((width as u32, height as u32, bgra))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_reads_the_page_size_and_scroll() {
        let metadata = FrameMetadata::parse(&serde_json::json!({
            "offsetTop": 0, "pageScaleFactor": 1, "deviceWidth": 780, "deviceHeight": 493.5,
            "scrollOffsetX": 0, "scrollOffsetY": 120, "timestamp": 1796130920.012
        }));
        assert_eq!((metadata.css_width, metadata.css_height), (780., 493.5));
        assert_eq!(metadata.scroll_y, 120.);
        assert!(metadata.timestamp > 1.0e9);
    }

    #[test]
    fn a_frame_caught_between_two_scales_does_not_fit() {
        let page = FrameMetadata { css_width: 400., css_height: 300., ..Default::default() };
        assert!(page.fits(800, 600) && page.fits(600, 450) && page.fits(400, 300));
        assert!(page.fits(500, 375), "a fractional scale");
        let odd = FrameMetadata { css_width: 780., css_height: 493.5, ..Default::default() };
        assert!(odd.fits(975, 617), "rounded to whole pixels");
        assert!(!page.fits(498, 600), "mid-move");
        // Wide and short at 1.25: 151.25 device pixels tall, drawn as 151.
        let strip = FrameMetadata { css_width: 1600., css_height: 121., ..Default::default() };
        assert!(strip.fits(2000, 151) && strip.fits(2000, 152));
        assert!(!strip.fits(2000, 242), "the old scale down, the new one across");
        let tall = FrameMetadata { css_width: 121., css_height: 1600., ..Default::default() };
        assert!(tall.fits(151, 2000));
        assert!(FrameMetadata::default().fits(10, 10), "nothing to compare with");
    }

    #[test]
    fn a_jpeg_decodes_to_bgra() {
        // A 2×1 JPEG: a red pixel and a blue one.
        let mut jpeg = Vec::new();
        let image = image::RgbImage::from_raw(2, 1, vec![255, 0, 0, 0, 0, 255]).unwrap();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 100).encode_image(&image).unwrap();
        let (width, height, bgra) = decode_jpeg(&jpeg).unwrap();
        assert_eq!((width, height, bgra.len()), (2, 1, 8));
        // Blue, green, red, alpha: the first pixel is mostly red.
        assert!(bgra[2] > 200 && bgra[0] < 80, "{bgra:?}");
        assert_eq!(bgra[3], 255);
    }

    #[test]
    fn newer_frames_replace_ones_not_yet_decoded() {
        let (wake, mut woken) = futures::channel::mpsc::unbounded();
        let frames = Frames::start(wake);
        let jpeg = |shade: u8| {
            let mut jpeg = Vec::new();
            let image = image::RgbImage::from_raw(1, 1, vec![shade, shade, shade]).unwrap();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 100).encode_image(&image).unwrap();
            base64::engine::general_purpose::STANDARD.encode(jpeg)
        };
        frames.push(jpeg(10), FrameMetadata::default());
        frames.push(jpeg(250), FrameMetadata::default());
        futures::executor::block_on(futures::StreamExt::next(&mut woken)).unwrap();
        // Whichever was decoded first, the newest is what stays.
        let mut last = None;
        for _ in 0..50 {
            if let Some(frame) = frames.take() {
                last = Some(frame.bgra[0]);
            }
            if last.is_some_and(|b| b > 200) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(last.is_some_and(|b| b > 200), "the newest frame is shown: {last:?}");
        frames.close();
    }
}
