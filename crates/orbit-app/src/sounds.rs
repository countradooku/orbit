//! Notification sounds (Settings › Notifications): a short tone of Orbit's
//! own for each kind of note, so an ear can tell them apart without
//! looking. An agent that needs you rises, a finished turn chimes once, a
//! failed turn falls low (T3's desktop has no failure alert at all).
//!
//! The tones are synthesized, not files, and played on the default output
//! device from a short-lived thread; with no device (or no audio stack),
//! the window's system bell plays instead.

use std::time::Duration;

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use serde::{Deserialize, Serialize};

/// Which kinds of note make a sound, kept on this computer (`ShellPrefs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundPrefs {
    pub needs_you: bool,
    pub finished: bool,
    pub failed: bool,
}

impl Default for SoundPrefs {
    fn default() -> Self {
        Self { needs_you: true, finished: false, failed: true }
    }
}

impl SoundPrefs {
    pub fn plays(&self, kind: Tone) -> bool {
        match kind {
            Tone::NeedsYou => self.needs_you,
            Tone::Finished => self.finished,
            Tone::Failed => self.failed,
            // SnapShot has its own switch.
            Tone::Capture => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    NeedsYou,
    Finished,
    Failed,
    /// A SnapShot capture: a quick, soft pop.
    Capture,
}

/// One note: frequency in Hz, start and length in seconds.
struct Note(f32, f32, f32);

impl Tone {
    fn notes(self) -> &'static [Note] {
        match self {
            // E5 then A5: rising, asking.
            Tone::NeedsYou => &[Note(659.25, 0.0, 0.12), Note(880.0, 0.13, 0.18)],
            // One soft C6 that rings out.
            Tone::Finished => &[Note(1046.5, 0.0, 0.35)],
            // A4 then E4, longer: falling, unmistakably not the others.
            Tone::Failed => &[Note(440.0, 0.0, 0.18), Note(329.63, 0.2, 0.32)],
            // G6 then C7, quick: a pop, not a message.
            Tone::Capture => &[Note(1567.98, 0.0, 0.05), Note(2093.0, 0.04, 0.07)],
        }
    }

    /// The tone as mono samples at `rate`: sines with a quick attack and
    /// an exponential decay, so nothing clicks.
    pub fn samples(self, rate: u32) -> Vec<f32> {
        let rate_f = rate as f32;
        let end = self.notes().iter().map(|n| n.1 + n.2).fold(0., f32::max) + 0.02;
        let mut out = vec![0f32; (end * rate_f) as usize];
        for Note(freq, start, len) in self.notes() {
            let first = (start * rate_f) as usize;
            let count = (len * rate_f) as usize;
            for i in 0..count {
                let t = i as f32 / rate_f;
                let attack = (t / 0.008).min(1.);
                let decay = (-t * 6. / len).exp();
                let tail = ((len - t) / 0.01).clamp(0., 1.);
                let wave = (std::f32::consts::TAU * freq * t).sin() + 0.25 * (std::f32::consts::TAU * freq * 2. * t).sin();
                if let Some(s) = out.get_mut(first + i) {
                    *s += 0.18 * wave * attack * decay * tail;
                }
            }
        }
        out
    }
}

/// Plays `tone` without waiting for it. `false` when there is no output
/// device (the caller rings the system bell instead).
pub fn play(tone: Tone) -> bool {
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else { return false };
    let Ok(supported) = device.default_output_config() else { return false };
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let samples = tone.samples(config.sample_rate.0);
    let seconds = samples.len() as f32 / config.sample_rate.0 as f32;
    // The stream must stay on the thread that made it on some platforms;
    // that thread keeps it for the tone's length, then drops it.
    std::thread::spawn(move || {
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, &config, samples),
            SampleFormat::I16 => build::<i16>(&device, &config, samples),
            SampleFormat::U16 => build::<u16>(&device, &config, samples),
            SampleFormat::I32 => build::<i32>(&device, &config, samples),
            _ => None,
        };
        let playing = stream.as_ref().is_some_and(|s| s.play().is_ok());
        if playing {
            std::thread::sleep(Duration::from_secs_f32(seconds + 0.15));
        }
        drop(stream);
    });
    true
}

fn build<T: SizedSample + FromSample<f32>>(device: &cpal::Device, config: &StreamConfig, samples: Vec<f32>) -> Option<cpal::Stream> {
    let channels = usize::from(config.channels.max(1));
    let mut at = 0;
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                for frame in data.chunks_mut(channels) {
                    let s = samples.get(at).copied().unwrap_or(0.);
                    at += 1;
                    for out in frame {
                        *out = T::from_sample(s);
                    }
                }
            },
            |e| log::debug!("notification sound: {e}"),
            None,
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_sounds_different_and_never_clips() {
        let rate = 48_000;
        let tones = [Tone::NeedsYou, Tone::Finished, Tone::Failed].map(|t| t.samples(rate));
        for samples in &tones {
            assert!(samples.iter().all(|s| s.abs() <= 0.5), "quiet enough not to clip");
            assert!(samples.iter().any(|s| s.abs() > 0.05), "audible");
            assert!(samples.first().unwrap().abs() < 0.01 && samples.last().unwrap().abs() < 0.01, "no clicks");
        }
        assert_ne!(tones[0].len(), tones[1].len());
        assert!(tones[2].len() > tones[0].len(), "the failure alert is the longest");
        // Rising versus falling: the pitch (zero crossings) of each half.
        let pitch = |part: &[f32]| part.windows(2).filter(|w| (w[0] < 0.) != (w[1] < 0.) && w[0].abs() + w[1].abs() > 1e-4).count();
        let halves = |s: &[f32]| (pitch(&s[..s.len() / 2]), pitch(&s[s.len() / 2..]));
        let (a, b) = halves(&tones[0]);
        assert!(b > a, "needs you rises: {a} then {b}");
        let (a, b) = halves(&tones[2]);
        assert!(b < a, "failed falls: {a} then {b}");
    }

    #[test]
    fn finished_is_quiet_unless_asked() {
        let prefs = SoundPrefs::default();
        assert!(prefs.plays(Tone::NeedsYou) && prefs.plays(Tone::Failed) && !prefs.plays(Tone::Finished));
    }
}
