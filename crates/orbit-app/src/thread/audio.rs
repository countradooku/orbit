//! Audio in replies: `![name](clip.mp3)` is a player chip on its line,
//! with play / pause and the time. Files on this computer are decoded with
//! Symphonia (MP3, WAV, FLAC, Ogg Vorbis, AAC/M4A) and played on the
//! default output; one plays at a time. A web address opens in the
//! browser, which streams it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::*;

use super::media::Source;
use crate::assets::Lucide;

/// Decoded audio: interleaved samples.
struct Clip {
    samples: Vec<f32>,
    rate: u32,
    channels: usize,
}

impl Clip {
    fn seconds(&self) -> f32 {
        self.samples.len() as f32 / (self.rate as f32 * self.channels.max(1) as f32)
    }
}

/// Clips longer than this are not decoded (a reply's voice note or sound
/// effect is short; a whole album is not for the timeline).
const MAX_SECONDS: f32 = 20. * 60.;

fn decode(path: &Path) -> Result<Clip, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("Not a sound Orbit can play ({e})"))?;
    let mut format = probed.format;
    let track = format.default_track().ok_or("The file has no sound in it.")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| e.to_string())?;
    let mut samples = Vec::new();
    let (mut rate, mut channels) = (track.codec_params.sample_rate.unwrap_or(44_100), track.codec_params.channels.map_or(2, |c| c.count()));
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track_id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else { continue };
        let spec = *decoded.spec();
        rate = spec.rate;
        channels = spec.channels.count();
        let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        buffer.copy_interleaved_ref(decoded);
        samples.extend_from_slice(buffer.samples());
        if samples.len() as f32 > MAX_SECONDS * rate as f32 * channels as f32 {
            return Err("The recording is too long to play here.".into());
        }
    }
    if samples.is_empty() {
        return Err("The file has no sound in it.".into());
    }
    Ok(Clip { samples, rate, channels: channels.max(1) })
}

/// The sample of `clip` for output frame `frame` at `out_rate`, channel
/// `ch` of `out_channels` (linear resampling; extra channels repeat).
fn sample_at(clip: &Clip, frame: f64, ch: usize) -> f32 {
    let pos = frame * clip.rate as f64;
    let i = pos.floor() as usize;
    let t = (pos - i as f64) as f32;
    let c = ch % clip.channels;
    let get = |f: usize| clip.samples.get(f * clip.channels + c).copied().unwrap_or(0.);
    get(i) * (1. - t) + get(i + 1) * t
}

/// What is playing, and where every clip was left.
#[derive(Default)]
struct Player {
    current: Option<Playing>,
    /// Seconds into each clip, by path, where it was paused.
    positions: std::collections::HashMap<PathBuf, f32>,
    /// Clip lengths, once known.
    lengths: std::collections::HashMap<PathBuf, f32>,
    failed: std::collections::HashMap<PathBuf, SharedString>,
}

struct Playing {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    /// Seconds played, ×1000, from the start of the clip.
    millis: Arc<AtomicU64>,
    done: Arc<AtomicBool>,
}

impl Global for Player {}

fn build<T: SizedSample + FromSample<f32>>(device: &cpal::Device, config: &StreamConfig, clip: Arc<Clip>, start: f32, millis: Arc<AtomicU64>, done: Arc<AtomicBool>) -> Option<cpal::Stream> {
    let channels = usize::from(config.channels.max(1));
    let rate = f64::from(config.sample_rate.0);
    let mut frame = (f64::from(start) * rate) as u64;
    let total = f64::from(clip.seconds());
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                for out in data.chunks_mut(channels) {
                    let t = frame as f64 / rate;
                    for (ch, s) in out.iter_mut().enumerate() {
                        *s = T::from_sample(if t < total { sample_at(&clip, t, ch) } else { 0. });
                    }
                    frame += 1;
                }
                let t = frame as f64 / rate;
                millis.store((t * 1000.) as u64, Ordering::Relaxed);
                if t >= total {
                    done.store(true, Ordering::Relaxed);
                }
            },
            |e| log::debug!("audio: {e}"),
            None,
        )
        .ok()
}

/// Starts `path` from `start` seconds, stopping what plays.
fn start(path: PathBuf, from: f32, cx: &mut App) {
    stop_current(cx);
    let stop = Arc::new(AtomicBool::new(false));
    let millis = Arc::new(AtomicU64::new((from * 1000.) as u64));
    let done = Arc::new(AtomicBool::new(false));
    cx.default_global::<Player>().current = Some(Playing { path: path.clone(), stop: stop.clone(), millis: millis.clone(), done: done.clone() });
    let ticking = done.clone();
    let (tx, rx) = std::sync::mpsc::channel::<Result<f32, String>>();
    std::thread::spawn(move || {
        let clip = match decode(&path) {
            Ok(c) => Arc::new(c),
            Err(e) => {
                let _ = tx.send(Err(e));
                done.store(true, Ordering::Relaxed);
                return;
            }
        };
        let _ = tx.send(Ok(clip.seconds()));
        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            done.store(true, Ordering::Relaxed);
            return;
        };
        let Ok(supported) = device.default_output_config() else { return };
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        // The stream lives on this thread until the clip ends or is stopped.
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, &config, clip, from, millis, done.clone()),
            SampleFormat::I16 => build::<i16>(&device, &config, clip, from, millis, done.clone()),
            SampleFormat::U16 => build::<u16>(&device, &config, clip, from, millis, done.clone()),
            SampleFormat::I32 => build::<i32>(&device, &config, clip, from, millis, done.clone()),
            _ => None,
        };
        if !stream.as_ref().is_some_and(|s| s.play().is_ok()) {
            done.store(true, Ordering::Relaxed);
            return;
        }
        while !stop.load(Ordering::Relaxed) && !done.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(30));
        }
        drop(stream);
    });
    // The time on the chip moves four times a second while it plays (a
    // clock, not an animation: reduced motion leaves it as it is).
    cx.spawn(async move |cx| {
        while !ticking.load(Ordering::Relaxed) {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let playing = cx.update(|cx| {
                cx.refresh_windows();
                cx.default_global::<Player>().current.as_ref().is_some_and(|c| Arc::ptr_eq(&c.done, &ticking))
            });
            if !playing {
                break;
            }
        }
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
    // The length, or why it can't play, once decoded.
    cx.spawn(async move |cx| {
        let result = cx.background_spawn(async move { rx.recv().ok() }).await;
        cx.update(|cx| {
            let player = cx.default_global::<Player>();
            if let Some(current) = player.current.as_ref() {
                let path = current.path.clone();
                match result {
                    Some(Ok(seconds)) => {
                        player.lengths.insert(path, seconds);
                    }
                    Some(Err(e)) => {
                        player.failed.insert(path, e.into());
                        player.current = None;
                    }
                    None => {}
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Pauses what plays, keeping its place.
fn stop_current(cx: &mut App) {
    let player = cx.default_global::<Player>();
    if let Some(current) = player.current.take() {
        current.stop.store(true, Ordering::Relaxed);
        let at = current.millis.load(Ordering::Relaxed) as f32 / 1000.;
        let finished = current.done.load(Ordering::Relaxed);
        player.positions.insert(current.path, if finished { 0. } else { at });
    }
}

fn clock(seconds: f32) -> String {
    let s = seconds.max(0.).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The player chip for an audio file in a reply.
pub(crate) fn player(id: &str, name: &str, source: Source, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let chip = h_flex()
        .id(ElementId::Name(format!("{id}-audio").into()))
        .gap_1p5()
        .my_0p5()
        .h_7()
        .px_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .text_sm()
        .cursor_pointer()
        .hover(|s| s.border_color(theme.ring));
    let path = match source {
        Source::Path(path) => path,
        Source::Uri(uri) => {
            let tip: SharedString = format!("Open {uri} in the browser").into();
            return chip
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(move |_, _, cx| cx.open_url(&uri))
                .child(Icon::new(Lucide::Music).xsmall().text_color(theme.muted_foreground))
                .child(name.to_owned())
                .into_any_element();
        }
        Source::Image(_) => return div().into_any_element(),
    };
    // Finished playing: rewind it.
    {
        let player = cx.default_global::<Player>();
        if player.current.as_ref().is_some_and(|c| c.path == path && c.done.load(Ordering::Relaxed)) {
            stop_current(cx);
        }
    }
    let player = cx.default_global::<Player>();
    let playing = player.current.as_ref().filter(|c| c.path == path);
    let at = match playing {
        Some(c) => c.millis.load(Ordering::Relaxed) as f32 / 1000.,
        None => player.positions.get(&path).copied().unwrap_or(0.),
    };
    let is_playing = playing.is_some();
    let length = player.lengths.get(&path).copied();
    let failed = player.failed.get(&path).cloned();
    let _ = window;
    let time = match length {
        Some(len) => format!("{} / {}", clock(at), clock(len)),
        None if at > 0. => clock(at),
        None => String::new(),
    };
    let tip: SharedString = match &failed {
        Some(e) => e.clone(),
        None => path.display().to_string().into(),
    };
    let toggle = path.clone();
    chip.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(move |_, _, cx| {
            let playing_this = cx.default_global::<Player>().current.as_ref().is_some_and(|c| c.path == toggle);
            if playing_this {
                stop_current(cx);
            } else {
                cx.default_global::<Player>().failed.remove(&toggle);
                let from = cx.default_global::<Player>().positions.get(&toggle).copied().unwrap_or(0.);
                start(toggle.clone(), from, cx);
            }
            cx.refresh_windows();
        })
        .child(
            Icon::new(if failed.is_some() {
                Lucide::TriangleAlert
            } else if is_playing {
                Lucide::Pause
            } else {
                Lucide::Play
            })
            .xsmall()
            .text_color(if failed.is_some() { theme.danger } else { theme.foreground }),
        )
        .child(Icon::new(Lucide::Music).xsmall().text_color(theme.muted_foreground))
        .child(name.to_owned())
        .when(!time.is_empty(), |el| el.child(div().text_xs().text_color(theme.muted_foreground).child(time)))
        .into_any_element()
}

use gpui_kit::prelude::FluentBuilder as _;

#[cfg(test)]
mod tests {
    use super::{clock, decode, sample_at};

    #[test]
    fn wav_files_decode_and_resample() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("beep.wav");
        let spec = hound::WavSpec { channels: 1, sample_rate: 8_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..8_000 {
            w.write_sample(if i % 2 == 0 { 8_000i16 } else { -8_000 }).unwrap();
        }
        w.finalize().unwrap();
        let clip = decode(&path).unwrap();
        assert_eq!((clip.rate, clip.channels), (8_000, 1));
        assert!((clip.seconds() - 1.0).abs() < 0.01);
        // Mono feeds both output channels.
        assert_eq!(sample_at(&clip, 0., 0), sample_at(&clip, 0., 1));
        assert_eq!(clock(63.4), "1:03");
        assert!(decode(&dir.path().join("missing.mp3")).is_err());
    }
}
