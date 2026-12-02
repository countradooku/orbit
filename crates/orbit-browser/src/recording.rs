//! Screen recordings of a page: frames as the page draws them, with the
//! pointer drawn over each (the page itself shows no cursor), encoded as an
//! animated GIF the composer attaches.
//!
//! No UI and no engine in here: [`Recorder`] takes BGRA frames and pointer
//! positions in frame pixels, and [`Recorder::finish`] encodes.

use std::sync::Arc;
use std::time::{Duration, Instant};

use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, RgbaImage};

/// Frames kept at most per second: a page that redraws faster is sampled.
pub const FRAMES_PER_SECOND: u32 = 10;
/// A recording stops by itself after this long.
pub const MAX_LENGTH: Duration = Duration::from_secs(60);
/// Frames are scaled down to this width at most, to keep the file small.
pub const MAX_WIDTH: u32 = 960;

/// A finished recording: an animated GIF.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    gif: Arc<[u8]>,
    size: (u32, u32),
    length: Duration,
    url: Option<url::Url>,
}

impl Recording {
    /// The animated GIF's bytes.
    pub fn gif(&self) -> &[u8] {
        &self.gif
    }

    /// Its size in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// How long it plays.
    pub fn length(&self) -> Duration {
        self.length
    }

    /// The page it was recorded on.
    pub fn url(&self) -> Option<&url::Url> {
        self.url.as_ref()
    }

    pub(crate) fn with_url(mut self, url: Option<url::Url>) -> Self {
        self.url = url;
        self
    }
}

/// Where the pointer is over a frame, in its pixels, and whether a button is down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pointer {
    pub x: f32,
    pub y: f32,
    pub pressed: bool,
}

/// Collects a recording's frames.
pub(crate) struct Recorder {
    started: Instant,
    /// Each kept frame (pointer drawn) and when it was shown.
    frames: Vec<(RgbaImage, Instant)>,
    /// The last frame as the page drew it, scaled, to redraw the pointer on
    /// when only the pointer moves (a still page sends no frames).
    base: Option<RgbaImage>,
    /// The scale from the page's frames to the recording's.
    scale: f32,
    pointer: Option<Pointer>,
}

impl Recorder {
    pub(crate) fn new(at: Instant) -> Self {
        Self { started: at, frames: Vec::new(), base: None, scale: 1., pointer: None }
    }

    /// Whether the recording reached [`MAX_LENGTH`].
    pub(crate) fn is_full(&self, now: Instant) -> bool {
        now.duration_since(self.started) >= MAX_LENGTH
    }

    /// A frame the page drew: `bgra` rows of `width` pixels.
    pub(crate) fn push_frame(&mut self, bgra: &[u8], width: u32, height: u32, at: Instant) {
        if width == 0 || height == 0 || bgra.len() < (width * height * 4) as usize || self.is_full(at) {
            return;
        }
        let mut rgba = Vec::with_capacity(bgra.len());
        for px in bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        let Some(image) = RgbaImage::from_raw(width, height, rgba) else { return };
        let image = if width > MAX_WIDTH {
            let target = (MAX_WIDTH, ((height as f32) * MAX_WIDTH as f32 / width as f32).round().max(1.) as u32);
            self.scale = MAX_WIDTH as f32 / width as f32;
            image::imageops::resize(&image, target.0, target.1, image::imageops::FilterType::Triangle)
        } else {
            self.scale = 1.;
            image
        };
        // Frames of another size (a resize) keep the first size.
        if let Some((first, _)) = self.frames.first()
            && first.dimensions() != image.dimensions()
        {
            let (w, h) = first.dimensions();
            self.base = Some(image::imageops::resize(&image, w, h, image::imageops::FilterType::Triangle));
        } else {
            self.base = Some(image);
        }
        self.keep(at);
    }

    /// The pointer moved, pressed or left (`None`), in the page frames' pixels.
    pub(crate) fn set_pointer(&mut self, pointer: Option<Pointer>, at: Instant) {
        let scaled = pointer.map(|p| Pointer { x: p.x * self.scale, y: p.y * self.scale, pressed: p.pressed });
        if scaled != self.pointer {
            self.pointer = scaled;
            if self.base.is_some() && !self.is_full(at) {
                self.keep(at);
            }
        }
    }

    /// Keeps the current frame with the pointer drawn, unless one was kept
    /// less than a frame's time ago (then that one is replaced).
    fn keep(&mut self, at: Instant) {
        let Some(base) = &self.base else { return };
        let mut frame = base.clone();
        if let Some(pointer) = self.pointer {
            draw_pointer(&mut frame, pointer);
        }
        let interval = Duration::from_secs(1) / FRAMES_PER_SECOND;
        let several = self.frames.len() > 1;
        match self.frames.last_mut() {
            Some((last, shown)) if several && at.duration_since(*shown) < interval => *last = frame,
            _ => self.frames.push((frame, at)),
        }
    }

    #[cfg(test)]
    /// How many frames are kept.
    pub(crate) fn len(&self) -> usize {
        self.frames.len()
    }

    /// Encodes the GIF (slow: call it off the UI thread). `None` without frames.
    pub(crate) fn finish(self, stopped: Instant) -> Option<Recording> {
        let (first, _) = self.frames.first()?;
        let size = first.dimensions();
        let mut gif = Vec::new();
        {
            let mut encoder = GifEncoder::new_with_speed(&mut gif, 20);
            encoder.set_repeat(Repeat::Infinite).ok()?;
            let ends: Vec<Instant> =
                self.frames.iter().skip(1).map(|(_, at)| *at).chain(std::iter::once(stopped)).collect();
            for ((image, at), end) in self.frames.into_iter().zip(ends) {
                // GIF delays are in hundredths of a second; at least two.
                let millis = end.saturating_duration_since(at).as_millis().clamp(20, 60_000) as u32;
                let delay = Delay::from_numer_denom_ms(millis, 1);
                encoder.encode_frame(Frame::from_parts(image, 0, 0, delay)).ok()?;
            }
        }
        Some(Recording {
            gif: gif.into(),
            size,
            length: stopped.saturating_duration_since(self.started).min(MAX_LENGTH),
            url: None,
        })
    }
}

/// Draws an arrow pointer with its tip at `pointer`: white with a dark
/// outline, and a ring around the tip while a button is down.
fn draw_pointer(image: &mut RgbaImage, pointer: Pointer) {
    // The arrow, as rows of (start, end) columns from the tip, in a 12×19 grid.
    const ARROW: [(i32, i32); 17] = [
        (0, 0),
        (0, 1),
        (0, 2),
        (0, 3),
        (0, 4),
        (0, 5),
        (0, 6),
        (0, 7),
        (0, 8),
        (0, 9),
        (0, 10),
        (0, 11),
        (0, 7),
        (0, 4),
        (0, 2),
        (4, 5),
        (5, 6),
    ];
    let (width, height) = (image.width() as i32, image.height() as i32);
    let (tx, ty) = (pointer.x.round() as i32, pointer.y.round() as i32);
    let mut put = |x: i32, y: i32, rgba: [u8; 4]| {
        if (0..width).contains(&x) && (0..height).contains(&y) {
            image.put_pixel(x as u32, y as u32, image::Rgba(rgba));
        }
    };
    if pointer.pressed {
        for angle in 0..64 {
            let a = angle as f32 / 64. * std::f32::consts::TAU;
            for r in [9., 10.] {
                put(tx + (a.cos() * r) as i32, ty + (a.sin() * r) as i32, [59, 130, 246, 255]);
            }
        }
    }
    for (row, &(start, end)) in ARROW.iter().enumerate() {
        let y = ty + row as i32;
        for col in start..=end {
            let edge = col == start || col == end || row == ARROW.len() - 1 || row == 0;
            put(tx + col, y, if edge { [20, 20, 20, 255] } else { [255, 255, 255, 255] });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32, shade: u8) -> Vec<u8> {
        vec![shade; (width * height * 4) as usize]
    }

    #[test]
    fn frames_are_sampled_scaled_and_drawn_with_the_pointer() {
        let start = Instant::now();
        let mut recorder = Recorder::new(start);
        let ms = |n: u64| start + Duration::from_millis(n);
        recorder.push_frame(&frame(1920, 1080, 200), 1920, 1080, ms(0));
        recorder.push_frame(&frame(1920, 1080, 100), 1920, 1080, ms(10));
        // Faster than ten a second: the second replaces nothing kept yet
        // (the first frame stays), the third replaces the second.
        recorder.push_frame(&frame(1920, 1080, 50), 1920, 1080, ms(20));
        assert_eq!(recorder.len(), 2);
        // Only the pointer moves: a frame with it drawn, at the frame's scale.
        recorder.set_pointer(Some(Pointer { x: 960., y: 540., pressed: false }), ms(500));
        assert_eq!(recorder.len(), 3);
        let (last, _) = recorder.frames.last().unwrap();
        assert_eq!(last.dimensions(), (960, 540));
        assert_eq!(last.get_pixel(480, 540 / 2).0, [20, 20, 20, 255], "the pointer's tip, scaled by half");
        assert_eq!(last.get_pixel(482, 540 / 2 + 5).0, [255, 255, 255, 255], "inside the arrow");
        assert!(!recorder.is_full(ms(59_000)) && recorder.is_full(ms(60_000)));

        let recording = recorder.finish(ms(1500)).expect("a recording");
        assert_eq!(recording.size(), (960, 540));
        assert_eq!(&recording.gif()[..6], b"GIF89a");
        assert_eq!(recording.length(), Duration::from_millis(1500));
        let decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(recording.gif().to_vec())).unwrap();
        use image::AnimationDecoder as _;
        let frames = decoder.into_frames().collect_frames().unwrap();
        assert_eq!(frames.len(), 3);
        // The last frame lasts until the recording stopped.
        assert_eq!(frames[2].delay().numer_denom_ms(), (1000, 1));
    }

    #[test]
    fn nothing_recorded_is_no_recording() {
        assert!(Recorder::new(Instant::now()).finish(Instant::now()).is_none());
    }
}
