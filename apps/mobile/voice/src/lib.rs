//! Orbit's dictation module for the mobile app, an nshm (`apps/mobile`
//! depends on it; see `docs/MOBILE.md`, Voice).
//!
//! Two things the composer's microphone needs that NSH does not give:
//!
//! * **Recognition that stays on the phone.** nsh-extra's `Speech` runs the
//!   session (one at a time, its events, the system prompts' declarations,
//!   the headless fake), but its platform recognizers may send audio to
//!   Apple's or Google's servers. [`install`] gives it this crate's
//!   recognizer instead: `SFSpeechRecognizer` with
//!   `requiresOnDeviceRecognition` on iOS (and macOS, for development
//!   builds), Android's on-device `SpeechRecognizer` service (Android 12+).
//!   Where the device can't recognize on itself (a language without an
//!   on-device model, an older Android) a session ends with
//!   `SpeechError::Unavailable` and the app offers the computer instead;
//!   nothing falls back to a server.
//! * **A recorder** ([`record`]) for transcription on the paired computer:
//!   the microphone's samples, kept in memory, which the app converts to
//!   16 kHz and sends to the host (`orbit_mobile::OrbitCore::transcribe_on_host`).
//!
//! Platform code is one file per platform (`apple.rs`, `android.rs`);
//! elsewhere nothing records and the recognizer refuses.

pub mod recorder;

mod errors;
mod fake;

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod apple;

#[cfg(target_os = "android")]
use self::android as platform;
#[cfg(any(target_os = "ios", target_os = "macos"))]
use self::apple as platform;
#[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
use self::none as platform;

use std::sync::Arc;

use nsh_core::platform::Os;
use nsh_core::prelude::*;
use nsh_extra::speech::{SpeechBackend, SpeechControl, SpeechError, SpeechRequest, SpeechSink};

pub use crate::recorder::{AudioSink, Captured, Finished, Recording, RecorderBackend, RecordingControl, can_record, record, set_recorder_backend};

/// The set: the recorder's fake for headless runs.
#[native_module("orbit-mobile-voice")]
fn native(registry: &mut Registry) {
    registry.fake(fake::NAME, Arc::new(fake::FakeRecorder::default()));
}

/// Which recognizer [`install`] gives nsh-extra on `os`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recognizer {
    /// This crate's, on the device.
    OnDevice,
    /// None: every session ends with `Unavailable` (the Windows and web
    /// recognizers are online services).
    Refuse,
    /// Leave nsh-extra's own: Linux recognizes nothing, and headless runs
    /// use its fake.
    Leave,
}

/// What [`install`] does on `os`, `headless` when a test runs the app.
pub fn recognizer_for(os: Os, headless: bool) -> Recognizer {
    match (os, headless) {
        (_, true) | (Os::Linux, _) => Recognizer::Leave,
        (Os::Ios | Os::Android | Os::MacOs, false) => Recognizer::OnDevice,
        (Os::Windows | Os::Web, false) => Recognizer::Refuse,
    }
}

/// Gives nsh-extra's `Speech` the recognizer that keeps audio on the
/// device. Call once when the app starts, on the engine's thread.
pub fn install() {
    match recognizer_for(os(), fake::headless()) {
        Recognizer::OnDevice => nsh_extra::speech::set_backend(Some(Arc::new(OnDevice))),
        Recognizer::Refuse => nsh_extra::speech::set_backend(Some(Arc::new(Refuse))),
        Recognizer::Leave => {}
    }
}

/// The platform's on-device recognizer.
struct OnDevice;

impl SpeechBackend for OnDevice {
    fn available(&self) -> bool {
        platform::can_recognize()
    }

    fn start(&self, request: SpeechRequest, events: SpeechSink) -> Box<dyn SpeechControl> {
        platform::recognize(request, events)
    }
}

struct Refuse;

impl SpeechBackend for Refuse {
    fn available(&self) -> bool {
        false
    }

    fn start(&self, _: SpeechRequest, events: SpeechSink) -> Box<dyn SpeechControl> {
        events.end(Some(SpeechError::Unavailable));
        Box::new(Nothing)
    }
}

/// A session or recording that ended before it began.
struct Nothing;

impl SpeechControl for Nothing {
    fn stop(&mut self) {}
    fn abort(&mut self) {}
}

impl RecordingControl for Nothing {
    fn stop(&mut self) {}
    fn abort(&mut self) {}
}

/// What the app says when a dictation fails: the words for `error`, and
/// whether the computer could do it instead (`offer_host`).
pub fn explain(error: SpeechError) -> (&'static str, bool) {
    match error {
        SpeechError::NotAllowed => ("Orbit isn’t allowed to use the microphone or speech recognition. Allow it in Settings.", false),
        SpeechError::NoSpeech => ("Nothing was heard.", false),
        SpeechError::AudioCapture => ("The microphone couldn’t be used.", false),
        SpeechError::LanguageNotSupported => ("This phone can’t recognize that language on the device.", true),
        SpeechError::Unavailable | SpeechError::Network => ("This phone can’t recognize speech on the device. Pick the computer in More › Dictation.", true),
        _ => ("Dictation stopped.", true),
    }
}

/// Platforms without a recognizer or a microphone of this crate's.
#[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
mod none {
    use super::*;

    pub(crate) fn can_recognize() -> bool {
        false
    }

    pub(crate) fn recognize(_: SpeechRequest, events: SpeechSink) -> Box<dyn SpeechControl> {
        events.end(Some(SpeechError::Unavailable));
        Box::new(Nothing)
    }

    pub(crate) fn can_record() -> bool {
        false
    }

    pub(crate) fn record(sink: AudioSink) -> Box<dyn RecordingControl> {
        sink.end(Some(SpeechError::Unavailable));
        Box::new(Nothing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_stays_on_the_device_wherever_a_recognizer_runs() {
        assert_eq!(recognizer_for(Os::Ios, false), Recognizer::OnDevice);
        assert_eq!(recognizer_for(Os::Android, false), Recognizer::OnDevice);
        assert_eq!(recognizer_for(Os::MacOs, false), Recognizer::OnDevice);
        // Their recognizers are online services: refused, not used.
        assert_eq!(recognizer_for(Os::Windows, false), Recognizer::Refuse);
        assert_eq!(recognizer_for(Os::Web, false), Recognizer::Refuse);
        assert_eq!(recognizer_for(Os::Linux, false), Recognizer::Leave);
        // Tests speak through nsh-extra's fake, whatever OS they claim.
        assert_eq!(recognizer_for(Os::Ios, true), Recognizer::Leave);
    }

    #[test]
    fn failures_say_what_to_do_and_when_the_computer_can_help() {
        assert!(explain(SpeechError::NotAllowed).0.contains("Settings"));
        assert!(!explain(SpeechError::NotAllowed).1);
        assert!(explain(SpeechError::Unavailable).1);
        assert!(explain(SpeechError::LanguageNotSupported).1);
        assert!(!explain(SpeechError::NoSpeech).1);
    }

    #[test]
    fn refused_sessions_end_unavailable() {
        assert!(!Refuse.available());
    }
}
