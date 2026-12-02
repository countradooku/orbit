//! The kit's `SpeechRecognizer` over Orbit's dictation worker.
//!
//! The kit's session pushes 16 kHz audio here on the UI thread; it is
//! converted and handed to the worker over a channel, so the UI thread never
//! decodes. Worker events come back on a task and are applied through the
//! kit's sink. Previews replace the hypothesis; the final, cleaned
//! transcript is committed as the session's one phrase, so the kit's
//! transcript is exactly what Whisper's final pass produced.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::speech::{RecognitionSession, SpeechError, SpeechRecognizer, SpeechSink};
use gpui_kit::*;
use orbit_voice::stream::{Preview, SessionConfig};
use orbit_voice::worker::{Event, Loader, SessionHandle, Worker};

/// What the pill shows beyond the kit's state.
#[derive(Default, Debug, Clone)]
pub struct Live {
    /// The model is being loaded.
    pub loading: bool,
    pub preview: Preview,
    pub heard_speech: bool,
    pub silence: Duration,
}

pub struct WhisperRecognizer {
    pub worker: Worker,
    pub loader: Arc<dyn Loader>,
    pub config: SessionConfig,
    pub live: Rc<RefCell<Live>>,
}

impl SpeechRecognizer for WhisperRecognizer {
    fn start(&self, sink: SpeechSink, cx: &mut App) -> Result<Box<dyn RecognitionSession>, SpeechError> {
        let (handle, events) = self.worker.start(self.loader.clone(), self.config.clone());
        let live = self.live.clone();
        *live.borrow_mut() = Live::default();
        let task = cx.spawn(async move |cx| {
            while let Ok(event) = events.recv().await {
                let done = matches!(event, Event::Final(_) | Event::Failed(_));
                cx.update(|cx| match event {
                    Event::Loading => {
                        live.borrow_mut().loading = true;
                        // Redraws the pill.
                        sink.hypothesis("", cx);
                    }
                    Event::Ready => {
                        live.borrow_mut().loading = false;
                        sink.ready(cx);
                    }
                    Event::Preview(preview) => {
                        let text = join(&preview);
                        live.borrow_mut().preview = preview;
                        sink.hypothesis(text, cx);
                    }
                    Event::Activity { heard_speech, silence } => {
                        let mut live = live.borrow_mut();
                        live.heard_speech = heard_speech;
                        live.silence = silence;
                    }
                    Event::Final(text) => {
                        live.borrow_mut().preview = Preview { stable: text.clone(), unstable: String::new() };
                        sink.phrase(text, cx);
                        sink.finish(cx);
                    }
                    Event::Failed(message) => sink.error(SpeechError::recognizer(std::io::Error::other(message)), cx),
                });
                if done {
                    break;
                }
            }
        });
        Ok(Box::new(Session { handle, samples: Vec::new(), _events: task }))
    }
}

fn join(preview: &Preview) -> String {
    match (preview.stable.is_empty(), preview.unstable.is_empty()) {
        (_, true) => preview.stable.clone(),
        (true, false) => preview.unstable.clone(),
        (false, false) => format!("{} {}", preview.stable, preview.unstable),
    }
}

struct Session {
    handle: SessionHandle,
    samples: Vec<f32>,
    _events: Task<()>,
}

impl RecognitionSession for Session {
    fn push_audio(&mut self, samples: &[i16], _: &mut App) {
        self.samples.clear();
        orbit_voice::audio::i16_to_f32(samples, &mut self.samples);
        self.handle.push(std::mem::take(&mut self.samples));
    }

    fn finish(&mut self, _: &mut App) {
        self.handle.finish();
    }
}

/// A recognizer for the microphone test in Settings: it only listens, so
/// the waveform shows the input level; nothing is transcribed.
pub struct LevelOnly;

impl SpeechRecognizer for LevelOnly {
    fn start(&self, sink: SpeechSink, cx: &mut App) -> Result<Box<dyn RecognitionSession>, SpeechError> {
        sink.ready(cx);
        Ok(Box::new(Listening(sink)))
    }
}

struct Listening(SpeechSink);

impl RecognitionSession for Listening {
    fn push_audio(&mut self, _: &[i16], _: &mut App) {}

    fn finish(&mut self, cx: &mut App) {
        self.0.finish(cx);
    }
}

/// Dictation transcribed on the thread's host: the recording is kept here
/// while the user speaks and sent when they stop
/// (`VoiceCommand::Transcribe`); the host's Whisper answers with the words.
/// No live preview: the host hears the recording once, whole.
pub struct HostRecognizer {
    pub app: Entity<crate::app_state::AppState>,
    /// The catalog model the host transcribes with.
    pub model: String,
    pub config: SessionConfig,
}

/// What the host is asked to transcribe.
pub fn host_request(model: &str, config: &SessionConfig) -> orbit_proto::Transcription {
    orbit_proto::Transcription {
        model: model.to_owned(),
        audio: Vec::new(),
        language: config.language.clone(),
        translate: config.translate,
        prompt: config.prompt.clone(),
    }
}

/// Adds `samples` to the recording, up to what a host accepts.
pub fn record(audio: &mut Vec<i16>, samples: &[i16]) {
    let room = orbit_proto::MAX_TRANSCRIBE_SAMPLES.saturating_sub(audio.len());
    audio.extend_from_slice(&samples[..samples.len().min(room)]);
}

/// The host's answer as the session's text, or why there is none.
pub fn host_transcript(reply: Result<orbit_proto::Reply, String>) -> Result<String, String> {
    use orbit_proto::{Reply, VoiceReply};
    match reply {
        Ok(Reply::Voice(VoiceReply::Transcript { text })) => Ok(text),
        Ok(_) => Err("The host answered something other than a transcript.".into()),
        Err(message) => Err(message),
    }
}

impl SpeechRecognizer for HostRecognizer {
    fn start(&self, sink: SpeechSink, cx: &mut App) -> Result<Box<dyn RecognitionSession>, SpeechError> {
        sink.ready(cx);
        Ok(Box::new(HostSession { app: self.app.clone(), request: Some(host_request(&self.model, &self.config)), sink, _reply: None }))
    }
}

struct HostSession {
    app: Entity<crate::app_state::AppState>,
    request: Option<orbit_proto::Transcription>,
    sink: SpeechSink,
    _reply: Option<Task<()>>,
}

impl RecognitionSession for HostSession {
    fn push_audio(&mut self, samples: &[i16], _: &mut App) {
        if let Some(request) = &mut self.request {
            record(&mut request.audio, samples);
        }
    }

    fn finish(&mut self, cx: &mut App) {
        let Some(request) = self.request.take() else { return };
        let sink = self.sink.clone();
        if request.audio.is_empty() {
            sink.finish(cx);
            return;
        }
        let command = orbit_proto::Command::Voice(orbit_proto::VoiceCommand::Transcribe(Box::new(request)));
        let reply = self.app.update(cx, |app, cx| app.call(command, cx));
        self._reply = Some(cx.spawn(async move |cx| {
            let result = host_transcript(reply.await);
            cx.update(|cx| match result {
                Ok(text) => {
                    sink.phrase(text, cx);
                    sink.finish(cx);
                }
                Err(message) => sink.error(SpeechError::recognizer(std::io::Error::other(message)), cx),
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::{MAX_TRANSCRIBE_SAMPLES, Reply, VoiceReply};
    use orbit_voice::stream::SessionConfig;

    #[test]
    fn the_host_gets_the_recording_with_the_language_and_vocabulary() {
        let config = SessionConfig { language: Some("de".into()), translate: true, prompt: "Orbit, GPUI".into(), ..Default::default() };
        let mut request = super::host_request("small", &config);
        let asked = (request.model.as_str(), request.language.as_deref(), request.translate, request.prompt.as_str());
        assert_eq!(asked, ("small", Some("de"), true, "Orbit, GPUI"));
        super::record(&mut request.audio, &[1, 2, 3]);
        super::record(&mut request.audio, &vec![0; MAX_TRANSCRIBE_SAMPLES]);
        assert_eq!(request.audio.len(), MAX_TRANSCRIBE_SAMPLES, "capped at what a host accepts");
        assert_eq!(&request.audio[..3], &[1, 2, 3]);
    }

    #[test]
    fn the_hosts_answer_becomes_the_text_or_the_error() {
        let heard = Ok(Reply::Voice(VoiceReply::Transcript { text: " hi".into() }));
        assert_eq!(super::host_transcript(heard), Ok(" hi".into()));
        let missing = "base.en isn’t installed on this host.".to_owned();
        assert_eq!(super::host_transcript(Err(missing.clone())), Err(missing));
        assert!(super::host_transcript(Ok(Reply::Done)).is_err());
    }
}
