//! Dictation in the composer: where the words are recognized, and the
//! host's half of it.
//!
//! By default the phone recognizes speech itself, on the device
//! (`apps/mobile/voice`: `SFSpeechRecognizer` with on-device recognition on
//! iOS, `SpeechRecognizer`'s on-device service on Android), and no audio
//! leaves the phone. The user may pick the computer instead: the app
//! records 16 kHz mono 16-bit audio and sends it to the paired host
//! ([`orbit_proto::VoiceCommand::Transcribe`]), which runs Whisper from a
//! model store of its own (`orbit-core`'s `engine/voice.rs`). Nothing is
//! sent anywhere else.
//!
//! Everything here is plain logic the app's screens and both recognizers
//! share: the five-minute cap and its warning, where the words land in the
//! draft, the audio the host takes, and the setting's stored form.

use std::time::Duration;

use orbit_proto::{Command, HostVoiceModel, MAX_TRANSCRIBE_SAMPLES, Reply, Transcription, VoiceCommand, VoiceReply};

use crate::core::OrbitCore;
use crate::model::MobileError;

/// The longest dictation, as on the desktop.
pub const MAX_DICTATION: Duration = Duration::from_secs(5 * 60);
/// How long before the cap the composer warns.
pub const CAP_WARNING: Duration = Duration::from_secs(30);
/// The sample rate the host takes.
pub const HOST_SAMPLE_RATE: u32 = 16_000;
/// The host's model when the user picked none: small, quick and installed
/// by most hosts that dictate.
pub const DEFAULT_HOST_MODEL: &str = "base.en";

/// Where dictation is recognized (Settings: Dictation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DictationEngine {
    /// The phone's own recognizer, on the device: audio stays on the phone.
    #[default]
    Phone,
    /// Recorded on the phone, transcribed by the paired computer with
    /// Whisper model `model`.
    Host { model: String },
}

impl DictationEngine {
    /// Its stored form: `phone`, or `host:<model>`.
    pub fn to_storage(&self) -> String {
        match self {
            DictationEngine::Phone => "phone".to_owned(),
            DictationEngine::Host { model } => format!("host:{model}"),
        }
    }

    /// Reads [`Self::to_storage`]'s form; anything else is the phone, which
    /// sends nothing anywhere.
    pub fn from_storage(stored: &str) -> Self {
        match stored.strip_prefix("host:") {
            Some(model) if !model.trim().is_empty() => DictationEngine::Host { model: model.trim().to_owned() },
            Some(_) => DictationEngine::Host { model: DEFAULT_HOST_MODEL.to_owned() },
            None => DictationEngine::Phone,
        }
    }

    pub fn is_host(&self) -> bool {
        matches!(self, DictationEngine::Host { .. })
    }
}

/// How a running dictation stands against [`MAX_DICTATION`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapState {
    Fine,
    /// Less than [`CAP_WARNING`] is left: the pill says so.
    Ending { seconds_left: u64 },
    /// The cap is reached: the dictation stops as if Done was pressed.
    Reached,
}

/// Where `elapsed` stands against the cap.
pub fn cap_state(elapsed: Duration) -> CapState {
    if elapsed >= MAX_DICTATION {
        CapState::Reached
    } else if elapsed + CAP_WARNING > MAX_DICTATION {
        let left = MAX_DICTATION - elapsed;
        // Rounded up: "1 s left" until the very end.
        CapState::Ending { seconds_left: left.as_secs() + u64::from(left.subsec_nanos() > 0) }
    } else {
        CapState::Fine
    }
}

/// The pill's timer: `0:07`, `4:59`.
pub fn clock_label(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// `draft` with dictated `words` after it, as typed: one space between
/// them (none after a line break or an opening bracket), a capital when the
/// draft is empty or ends a sentence, and the words trimmed. The phone's
/// text field reports no caret, so dictation continues the draft.
pub fn place_transcript(draft: &str, words: &str) -> String {
    let words = words.trim();
    if words.is_empty() {
        return draft.to_owned();
    }
    let before = draft.trim_end_matches([' ', '\t']);
    let last = before.chars().last();
    let sentence_starts = match last {
        None => true,
        Some(c) => matches!(c, '.' | '!' | '?' | '\n'),
    };
    let mut words = words.to_owned();
    if sentence_starts && let Some(first) = words.chars().next() {
        let upper: String = first.to_uppercase().collect();
        words.replace_range(..first.len_utf8(), &upper);
    }
    let glue = match last {
        None | Some('\n' | '(' | '[' | '{' | '"' | '\'' | '`') => "",
        Some(_) => " ",
    };
    format!("{before}{glue}{words}")
}

/// Mono `samples` at `rate` Hz as the host takes them: 16 kHz, 16-bit,
/// linearly resampled and clipped.
pub fn to_host_audio(samples: &[f32], rate: u32) -> Vec<i16> {
    let quantize = |s: f32| (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
    if rate == 0 || samples.is_empty() {
        return Vec::new();
    }
    if rate == HOST_SAMPLE_RATE {
        return samples.iter().copied().map(quantize).collect();
    }
    let step = rate as f64 / HOST_SAMPLE_RATE as f64;
    let len = ((samples.len() as f64) / step).floor() as usize;
    (0..len)
        .map(|i| {
            let at = i as f64 * step;
            let index = at.floor() as usize;
            let frac = (at - index as f64) as f32;
            let a = samples[index];
            let b = samples.get(index + 1).copied().unwrap_or(a);
            quantize(a + (b - a) * frac)
        })
        .collect()
}

/// Checks a recording before it is sent: the host refuses the same, but
/// five minutes of audio is worth not sending for nothing.
pub fn check_recording(audio: &[i16]) -> Result<(), MobileError> {
    if audio.is_empty() {
        return Err(MobileError::invalid("Nothing was recorded."));
    }
    if audio.len() > MAX_TRANSCRIBE_SAMPLES {
        return Err(MobileError::invalid("The recording is longer than five minutes."));
    }
    Ok(())
}

/// A speech model of the host's catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSpeechModel {
    /// The catalog id (`base.en`).
    pub id: String,
    pub installed: bool,
}

fn models(reply: Reply) -> Result<Vec<HostSpeechModel>, MobileError> {
    match reply {
        Reply::Voice(VoiceReply::Models(models)) => Ok(models
            .into_iter()
            .map(|HostVoiceModel { id, installed }| HostSpeechModel { id, installed })
            .collect()),
        _ => Err(MobileError::host("The computer answered something else.")),
    }
}

fn transcript(reply: Reply) -> Result<String, MobileError> {
    match reply {
        Reply::Voice(VoiceReply::Transcript { text }) => Ok(text.trim().to_owned()),
        _ => Err(MobileError::host("The computer answered something else.")),
    }
}

impl OrbitCore {
    /// The speech models the paired computer offers, and which it has.
    pub async fn host_speech_models(&self) -> Result<Vec<HostSpeechModel>, MobileError> {
        models(self.inner.ask(Command::Voice(VoiceCommand::Models)).await?)
    }

    /// Installs catalog model `model` on the paired computer (it downloads
    /// it there, verified); the models once it is installed.
    pub async fn install_host_speech_model(&self, model: String) -> Result<Vec<HostSpeechModel>, MobileError> {
        models(self.inner.ask(Command::Voice(VoiceCommand::Install { model })).await?)
    }

    /// Sends a recording (16 kHz mono, [`to_host_audio`]) to the paired
    /// computer, which transcribes it with `model`; the words heard.
    /// `language` is a Whisper code, or `None` to detect it.
    pub async fn transcribe_on_host(&self, model: String, audio: Vec<i16>, language: Option<String>) -> Result<String, MobileError> {
        check_recording(&audio)?;
        let request = Transcription { model, audio, language, translate: false, prompt: String::new() };
        transcript(self.inner.ask(Command::Voice(VoiceCommand::Transcribe(Box::new(request)))).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_round_trips_and_anything_unknown_stays_on_the_phone() {
        for engine in [DictationEngine::Phone, DictationEngine::Host { model: "small".into() }] {
            assert_eq!(DictationEngine::from_storage(&engine.to_storage()), engine);
        }
        assert_eq!(DictationEngine::from_storage(""), DictationEngine::Phone);
        assert_eq!(DictationEngine::from_storage("cloud"), DictationEngine::Phone);
        assert_eq!(DictationEngine::from_storage("host:"), DictationEngine::Host { model: DEFAULT_HOST_MODEL.into() });
        assert!(DictationEngine::Host { model: "x".into() }.is_host());
    }

    #[test]
    fn the_cap_warns_thirty_seconds_before_five_minutes() {
        assert_eq!(cap_state(Duration::from_secs(10)), CapState::Fine);
        assert_eq!(cap_state(Duration::from_secs(270)), CapState::Fine);
        assert_eq!(cap_state(Duration::from_millis(270_500)), CapState::Ending { seconds_left: 30 });
        assert_eq!(cap_state(Duration::from_secs(299)), CapState::Ending { seconds_left: 1 });
        assert_eq!(cap_state(Duration::from_millis(299_900)), CapState::Ending { seconds_left: 1 });
        assert_eq!(cap_state(MAX_DICTATION), CapState::Reached);
        assert_eq!(clock_label(Duration::from_secs(7)), "0:07");
        assert_eq!(clock_label(Duration::from_secs(299)), "4:59");
    }

    #[test]
    fn words_continue_the_draft_as_typed() {
        assert_eq!(place_transcript("", "fix the parser"), "Fix the parser");
        assert_eq!(place_transcript("Look at", " the tests "), "Look at the tests");
        assert_eq!(place_transcript("Done. ", "now the docs"), "Done. Now the docs");
        assert_eq!(place_transcript("- first\n", "second"), "- first\nSecond");
        assert_eq!(place_transcript("call (", "this"), "call (this");
        assert_eq!(place_transcript("Keep", "   "), "Keep");
        assert_eq!(place_transcript("", "éclair"), "Éclair");
    }

    #[test]
    fn audio_reaches_the_host_at_sixteen_kilohertz() {
        assert!(to_host_audio(&[], 48_000).is_empty());
        assert!(to_host_audio(&[0.5], 0).is_empty());
        assert_eq!(to_host_audio(&[0.0, 1.0, -1.0, 2.0], 16_000), vec![0, i16::MAX, -i16::MAX, i16::MAX]);
        // A second at 48 kHz is a second at 16 kHz: every third sample.
        let ramp: Vec<f32> = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
        let down = to_host_audio(&ramp, 48_000);
        assert_eq!(down.len(), 16_000);
        assert_eq!(down[1], (3.0 / 48_000.0 * i16::MAX as f32).round() as i16);
        // 8 kHz doubles, halfway samples between.
        assert_eq!(to_host_audio(&[0.0, 0.5], 8_000), vec![0, (0.25 * i16::MAX as f32).round() as i16, (0.5 * i16::MAX as f32).round() as i16, (0.5 * i16::MAX as f32).round() as i16]);
    }

    #[test]
    fn empty_and_too_long_recordings_are_not_sent() {
        assert_eq!(check_recording(&[]).unwrap_err().message, "Nothing was recorded.");
        assert!(check_recording(&vec![0; MAX_TRANSCRIBE_SAMPLES + 1]).is_err());
        assert!(check_recording(&[1, 2, 3]).is_ok());
    }

    #[test]
    fn replies_map_to_models_and_words() {
        let reply = Reply::Voice(VoiceReply::Models(vec![HostVoiceModel { id: "base.en".into(), installed: true }]));
        assert_eq!(models(reply).unwrap(), vec![HostSpeechModel { id: "base.en".into(), installed: true }]);
        assert_eq!(transcript(Reply::Voice(VoiceReply::Transcript { text: " hello \n".into() })).unwrap(), "hello");
        assert!(transcript(Reply::Done).is_err());
        assert!(models(Reply::Done).is_err());
    }
}
