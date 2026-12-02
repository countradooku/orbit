//! Audio files: decoded by symphonia (MP3, AAC and M4A, WAV, FLAC, Ogg
//! Vorbis) off the UI thread, played through the default output device
//! with cpal, with play, pause and seek.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// Samples decoded at most (all channels): about seven minutes of
/// 48 kHz stereo. Longer files play their beginning.
const MAX_SAMPLES: usize = 40_000_000;

/// Decoded audio, interleaved.
pub struct Clip {
    pub samples: Vec<f32>,
    pub channels: usize,
    pub rate: u32,
    /// The file was longer than [`MAX_SAMPLES`].
    pub cut: bool,
}

impl Clip {
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1)
    }

    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / f64::from(self.rate.max(1))
    }
}

/// Decodes `bytes`; `extension` helps tell the format.
pub fn decode(bytes: Arc<[u8]>, extension: &str) -> Result<Clip, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let probed = symphonia::default::get_probe()
        .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("Orbit can’t play this format ({e})."))?;
    let mut format = probed.format;
    let track = format.default_track().ok_or("It has no audio track.")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Orbit can’t decode this audio ({e})."))?;
    let mut rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut channels = track.codec_params.channels.map(|c| c.count()).unwrap_or(0);
    let mut samples = Vec::new();
    let mut cut = false;
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buffer) => {
                let spec = *buffer.spec();
                rate = spec.rate;
                channels = spec.channels.count();
                let mut interleaved = SampleBuffer::<f32>::new(buffer.capacity() as u64, spec);
                interleaved.copy_interleaved_ref(buffer);
                samples.extend_from_slice(interleaved.samples());
                if samples.len() >= MAX_SAMPLES {
                    samples.truncate(MAX_SAMPLES);
                    cut = true;
                    break;
                }
            }
            // A damaged packet is skipped.
            Err(Error::DecodeError(_)) => continue,
            Err(_) => break,
        }
    }
    if samples.is_empty() || channels == 0 || rate == 0 {
        return Err("It has no sound Orbit can play.".into());
    }
    Ok(Clip { samples, channels, rate, cut })
}

/// Where playback is, shared with the output callback.
pub struct Transport {
    /// Source frames played, times 1,000 (fractional while resampling).
    position: AtomicU64,
    playing: AtomicBool,
}

impl Transport {
    pub fn frame(&self) -> usize {
        (self.position.load(Ordering::Relaxed) / 1_000) as usize
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Relaxed);
    }

    pub fn seek(&self, frame: usize) {
        self.position.store(frame as u64 * 1_000, Ordering::Relaxed);
    }
}

/// A clip on the output device. Dropping it stops the sound.
pub struct Player {
    pub clip: Arc<Clip>,
    pub transport: Arc<Transport>,
    _stream: cpal::Stream,
}

impl Player {
    pub fn new(clip: Arc<Clip>) -> Result<Self, String> {
        use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
        let device = cpal::default_host().default_output_device().ok_or("There is no sound output.")?;
        let config = device.default_output_config().map_err(|e| format!("The sound output isn’t available ({e})."))?;
        let transport = Arc::new(Transport { position: AtomicU64::new(0), playing: AtomicBool::new(false) });
        let out_channels = usize::from(config.channels());
        let step = f64::from(clip.rate) / f64::from(config.sample_rate().0);
        let error = |e| log::warn!("audio preview: {e}");
        let stream_config = config.config();
        let (source, state) = (clip.clone(), transport.clone());
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device.build_output_stream(
                &stream_config,
                move |data: &mut [f32], _| fill(data, out_channels, step, &source, &state, |v| v),
                error,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_output_stream(
                &stream_config,
                move |data: &mut [i16], _| fill(data, out_channels, step, &source, &state, |v| (v * f32::from(i16::MAX)) as i16),
                error,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_output_stream(
                &stream_config,
                move |data: &mut [u16], _| fill(data, out_channels, step, &source, &state, |v| ((v + 1.0) * 0.5 * f32::from(u16::MAX)) as u16),
                error,
                None,
            ),
            other => return Err(format!("The sound output uses {other:?} samples, which Orbit can’t play.")),
        }
        .map_err(|e| format!("Couldn’t open the sound output ({e})."))?;
        stream.play().map_err(|e| format!("Couldn’t start the sound output ({e})."))?;
        Ok(Self { clip, transport, _stream: stream })
    }
}

/// Fills an output buffer from the clip at the transport's position,
/// resampling linearly and mapping channels (mono to every channel).
fn fill<T: Copy>(data: &mut [T], out_channels: usize, step: f64, clip: &Clip, state: &Transport, convert: impl Fn(f32) -> T) {
    let silence = convert(0.0);
    if !state.is_playing() {
        data.fill(silence);
        return;
    }
    let frames = clip.frames();
    let channels = clip.channels.max(1);
    let mut position = state.position.load(Ordering::Relaxed) as f64 / 1_000.0;
    for frame in data.chunks_mut(out_channels.max(1)) {
        let ix = position as usize;
        if ix + 1 >= frames {
            frame.fill(silence);
            state.set_playing(false);
            position = frames as f64;
            continue;
        }
        let t = (position - ix as f64) as f32;
        for (c, out) in frame.iter_mut().enumerate() {
            let source = c.min(channels - 1);
            let a = clip.samples[ix * channels + source];
            let b = clip.samples[(ix + 1) * channels + source];
            *out = convert((a + (b - a) * t).clamp(-1.0, 1.0));
        }
        position += step;
    }
    state.position.store((position * 1_000.0) as u64, Ordering::Relaxed);
}

/// `m:ss` for a time in seconds.
pub fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WAV file of `frames` frames of 16-bit mono at 8 kHz.
    fn wav(frames: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let data = frames * 2;
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&8_000u32.to_le_bytes());
        out.extend_from_slice(&16_000u32.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data.to_le_bytes());
        for i in 0..frames {
            out.extend_from_slice(&(((i % 2) as i16) * 16_000).to_le_bytes());
        }
        out
    }

    #[test]
    fn wav_files_decode_and_play_into_any_channel_layout() {
        let clip = decode(wav(8_000).into(), "wav").unwrap();
        assert_eq!((clip.channels, clip.rate, clip.frames()), (1, 8_000, 8_000));
        assert_eq!(clock(clip.seconds()), "0:01");
        assert!(decode(b"nope".to_vec().into(), "mp3").is_err());

        let state = Transport { position: AtomicU64::new(0), playing: AtomicBool::new(true) };
        // Mono into stereo at twice the rate: every frame twice, both sides.
        let mut out = [0.0f32; 8];
        fill(&mut out, 2, 0.5, &clip, &state, |v| v);
        assert_eq!(out[0], out[1]);
        assert_eq!(state.frame(), 2);
        // Paused: silence, and the position stays.
        state.set_playing(false);
        let mut out = [1.0f32; 4];
        fill(&mut out, 2, 0.5, &clip, &state, |v| v);
        assert_eq!(out, [0.0; 4]);
        assert_eq!(state.frame(), 2);
        // The end stops it.
        state.seek(clip.frames() - 1);
        state.set_playing(true);
        fill(&mut [0.0f32; 4], 2, 1.0, &clip, &state, |v| v);
        assert!(!state.is_playing());
    }
}
