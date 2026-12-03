//! The recorder of headless runs: the fake `"orbit-mobile-voice/recorder"`
//! ([`nsh_core::fake`]), installed as the recorder's backend before the app
//! starts. A test calls it by name (`Headless::call_fake`): `hear`
//! `[seconds]` puts that much of a tone (16 kHz) into the recording
//! running, `fail` `[error]` ends it with a `SpeechError` name
//! (`not-allowed`, `audio-capture`…), and `recordings` `[]` counts the
//! recordings started. Recordings listen at once, as if the user allowed
//! the microphone; a stop ends them with what they heard.
//!
//! Installing it also tells [`crate::install`] that this is a headless
//! run, whose speech is nsh-extra's fake: the phone's recognizer stays out.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use nsh_core::JsonValue;
use nsh_core::fake::Fake;

use crate::recorder::{AudioSink, RecorderBackend, RecordingControl, SpeechError, set_recorder_backend};

pub(crate) const NAME: &str = "orbit-mobile-voice/recorder";
const RATE: u32 = 16_000;

/// A fake was installed in this process: a headless run.
static HEADLESS: AtomicBool = AtomicBool::new(false);

pub(crate) fn headless() -> bool {
    HEADLESS.load(Ordering::Acquire)
}

#[derive(Default)]
struct Recordings {
    running: Option<AudioSink>,
    started: u64,
}

#[derive(Clone, Default)]
pub(crate) struct FakeRecorder(Arc<Mutex<Recordings>>);

impl FakeRecorder {
    fn recordings(&self) -> MutexGuard<'_, Recordings> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn running(&self) -> Result<AudioSink, String> {
        self.recordings().running.clone().filter(|s| !s.is_ended()).ok_or_else(|| "no recording runs".to_owned())
    }
}

struct Control(AudioSink);

impl RecordingControl for Control {
    fn stop(&mut self) {
        self.0.end(None);
    }
    fn abort(&mut self) {}
}

impl RecorderBackend for FakeRecorder {
    fn start(&self, sink: AudioSink) -> Box<dyn RecordingControl> {
        let mut recordings = self.recordings();
        recordings.started += 1;
        recordings.running = Some(sink.clone());
        sink.listening();
        Box::new(Control(sink))
    }
}

impl Fake for FakeRecorder {
    fn install(&self) {
        HEADLESS.store(true, Ordering::Release);
        *self.recordings() = Recordings::default();
        set_recorder_backend(Some(Arc::new(self.clone())));
    }

    fn call(&self, method: &str, args: &[JsonValue]) -> Result<JsonValue, String> {
        match method {
            "hear" => {
                let seconds = args.first().and_then(JsonValue::as_f64).ok_or("hear takes [seconds]")?;
                let count = (seconds.max(0.0) * f64::from(RATE)) as usize;
                let tone: Vec<f32> = (0..count).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.3).collect();
                self.running()?.push(&tone, RATE);
                Ok(JsonValue::Null)
            }
            "fail" => {
                let name = args.first().and_then(JsonValue::as_str).ok_or("fail takes [error]")?;
                let error = SpeechError::from_name(name).ok_or_else(|| format!("no speech error is named {name:?}"))?;
                self.running()?.end(Some(error));
                Ok(JsonValue::Null)
            }
            "recordings" => Ok(JsonValue::from(self.recordings().started)),
            _ => Err(format!("{NAME} has no method {method:?}")),
        }
    }
}
