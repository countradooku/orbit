//! iOS (and macOS, for development builds): the Speech framework's
//! `SFSpeechRecognizer` with `requiresOnDeviceRecognition`, fed by the
//! microphone through an `AVAudioEngine` tap, and the same tap recording
//! for the computer.
//!
//! A recognizer that can't recognize on the device (no on-device model for
//! the language) is refused before it hears anything: the session ends
//! `Unavailable`, so no audio reaches Apple's servers. Permission comes
//! first: speech recognition (for sessions), then the microphone, through
//! the system's prompts (the usage descriptions are nsh-extra's `speech`
//! declarations). Everything runs on the main thread, where results come.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use nsh_extra::speech::{SpeechControl, SpeechError, SpeechRequest, SpeechSink};
use objc2::AnyThread as _;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol as _};
use objc2::sel;
use objc2_av_foundation::{AVCaptureDevice, AVMediaTypeAudio};
use objc2_avf_audio::{AVAudioEngine, AVAudioPCMBuffer, AVAudioTime};
use objc2_foundation::{NSError, NSLocale, NSOperationQueue, NSString};
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask, SFSpeechRecognizer,
    SFSpeechRecognizerAuthorizationStatus,
};

use crate::recorder::{AudioSink, RecordingControl};

/// How long a stopped session waits for the recognizer's last result.
const STOP_LIMIT: Duration = Duration::from_secs(3);

thread_local! {
    /// The session running, on the main thread.
    static SPEECH: RefCell<Option<Speech>> = const { RefCell::new(None) };
    /// The recording running, on the main thread.
    static TAPE: RefCell<Option<Tape>> = const { RefCell::new(None) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

fn on_main(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

fn next_id() -> u64 {
    NEXT.with(|n| {
        let id = n.get();
        n.set(id + 1);
        id
    })
}

// ── The microphone ───────────────────────────────────────────────────

/// The microphone, tapped.
struct Mic {
    engine: Retained<AVAudioEngine>,
}

impl Mic {
    /// Starts the microphone, handing each buffer to `heard` (on an audio
    /// thread) with the tap's sample rate.
    fn open(heard: impl Fn(&AVAudioPCMBuffer, f64) + 'static) -> Result<Mic, SpeechError> {
        audio_session(true);
        // SAFETY: AVFAudio's documented API, on the main thread; the tap
        // block is copied by the engine.
        unsafe {
            let engine = AVAudioEngine::new();
            let input = engine.inputNode();
            let format = input.outputFormatForBus(0);
            let rate = format.sampleRate();
            if rate <= 0.0 || format.channelCount() == 0 {
                // No microphone.
                audio_session(false);
                return Err(SpeechError::AudioCapture);
            }
            let tap = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _when: NonNull<AVAudioTime>| {
                heard(buffer.as_ref(), rate);
            });
            input.installTapOnBus_bufferSize_format_block(0, 1024, Some(&format), RcBlock::as_ptr(&tap));
            engine.prepare();
            if let Err(error) = engine.startAndReturnError() {
                log::warn!("dictation: the microphone didn't start: {}", error.localizedDescription());
                input.removeTapOnBus(0);
                audio_session(false);
                return Err(SpeechError::AudioCapture);
            }
            Ok(Mic { engine })
        }
    }

    fn close(&self) {
        // SAFETY: as above.
        unsafe {
            self.engine.inputNode().removeTapOnBus(0);
            self.engine.stop();
        }
        audio_session(false);
    }
}

/// Channel 0 of `buffer`, the microphone's mono signal.
///
/// # Safety
///
/// `buffer` is a float PCM buffer (the input node's format).
unsafe fn mono(buffer: &AVAudioPCMBuffer) -> Vec<f32> {
    // SAFETY: AVAudioPCMBuffer's documented API; frameLength frames are
    // valid in each channel.
    unsafe {
        let channels = buffer.floatChannelData();
        if channels.is_null() {
            return Vec::new();
        }
        let frames = buffer.frameLength() as usize;
        std::slice::from_raw_parts((*channels).as_ptr(), frames).to_vec()
    }
}

#[cfg(target_os = "ios")]
fn audio_session(on: bool) {
    use objc2_avf_audio::{
        AVAudioSession, AVAudioSessionCategoryOptions, AVAudioSessionCategoryRecord, AVAudioSessionModeMeasurement,
        AVAudioSessionSetActiveOptions,
    };
    // SAFETY: AVAudioSession's documented API; the constants are the
    // framework's.
    unsafe {
        let session = AVAudioSession::sharedInstance();
        let result = if on {
            match (AVAudioSessionCategoryRecord, AVAudioSessionModeMeasurement) {
                (Some(category), Some(mode)) => session
                    .setCategory_mode_options_error(category, mode, AVAudioSessionCategoryOptions::DuckOthers)
                    .and_then(|()| session.setActive_withOptions_error(true, AVAudioSessionSetActiveOptions::empty())),
                _ => Ok(()),
            }
        } else {
            session.setActive_withOptions_error(false, AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation)
        };
        if let Err(error) = result {
            log::warn!("dictation: the audio session didn't change: {}", error.localizedDescription());
        }
    }
}

#[cfg(not(target_os = "ios"))]
fn audio_session(_: bool) {}

/// Asks for the microphone (the system's prompt, once), then runs
/// `granted` with the answer on the main thread.
fn ask_microphone(granted: impl FnOnce(bool) + Send + 'static) {
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        granted(false);
        return;
    };
    let once = Arc::new(Mutex::new(Some(granted)));
    let handler = RcBlock::new(move |answer: Bool| {
        let once = once.clone();
        on_main(move || {
            if let Some(granted) = once.lock().unwrap_or_else(|e| e.into_inner()).take() {
                granted(answer.as_bool());
            }
        });
    });
    // SAFETY: AVCaptureDevice's documented class method; the handler runs
    // on any queue and hops to the main one.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &handler) };
}

// ── Recognition ──────────────────────────────────────────────────────

struct Speech {
    id: u64,
    sink: SpeechSink,
    request: SpeechRequest,
    live: Option<Live>,
    stopping: bool,
    /// The transcript so far.
    text: String,
}

struct Live {
    mic: Mic,
    buffers: Retained<SFSpeechAudioBufferRecognitionRequest>,
    task: Retained<SFSpeechRecognitionTask>,
    _recognizer: Retained<SFSpeechRecognizer>,
}

pub(crate) fn can_recognize() -> bool {
    // SAFETY: SFSpeechRecognizer's documented API.
    unsafe { SFSpeechRecognizer::new().supportsOnDeviceRecognition() }
}

/// A session as nsh-extra controls it, from any thread.
struct Control {
    id: Arc<Mutex<Option<u64>>>,
}

impl Control {
    fn on_session(&self, f: impl FnOnce(u64) + Send + 'static) {
        let id = self.id.clone();
        on_main(move || {
            if let Some(id) = *id.lock().unwrap_or_else(|e| e.into_inner()) {
                f(id);
            }
        });
    }
}

impl SpeechControl for Control {
    fn stop(&mut self) {
        self.on_session(stop);
    }

    fn abort(&mut self) {
        self.on_session(|id| {
            if let Some(speech) = take(id) {
                close(&speech, true);
            }
        });
    }
}

pub(crate) fn recognize(request: SpeechRequest, sink: SpeechSink) -> Box<dyn SpeechControl> {
    let control = Control { id: Arc::default() };
    let slot = control.id.clone();
    on_main(move || {
        if sink.is_ended() {
            return;
        }
        let id = next_id();
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
        // One microphone: a recording or session left running ends.
        end_recording();
        if let Some(old) = SPEECH.with(|s| s.borrow().as_ref().map(|s| s.id)) {
            finish(old, None);
        }
        SPEECH.with(|s| *s.borrow_mut() = Some(Speech { id, sink, request, live: None, stopping: false, text: String::new() }));
        let handler = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
            on_main(move || {
                if status != SFSpeechRecognizerAuthorizationStatus::Authorized {
                    finish(id, Some(SpeechError::NotAllowed));
                    return;
                }
                ask_microphone(move |granted| if granted { listen(id) } else { finish(id, Some(SpeechError::NotAllowed)) });
            });
        });
        // SAFETY: Speech's documented class method.
        unsafe { SFSpeechRecognizer::requestAuthorization(&handler) };
    });
    Box::new(control)
}

fn listen(id: u64) {
    let Some((request, stopping)) = SPEECH.with(|s| s.borrow().as_ref().filter(|s| s.id == id).map(|s| (s.request.clone(), s.stopping)))
    else {
        return;
    };
    if stopping {
        finish(id, None);
        return;
    }
    match open(id, &request) {
        Ok(live) => {
            let sink = SPEECH.with(|s| {
                let mut s = s.borrow_mut();
                let speech = s.as_mut().filter(|s| s.id == id)?;
                speech.live = Some(live);
                Some(speech.sink.clone())
            });
            if let Some(sink) = sink {
                sink.start();
            }
        }
        Err(error) => finish(id, Some(error)),
    }
}

/// The recognizer, on the device, and the microphone feeding it.
fn open(id: u64, request: &SpeechRequest) -> Result<Live, SpeechError> {
    // SAFETY: Speech's documented API, on the main thread.
    unsafe {
        let recognizer = match &request.lang {
            Some(lang) => {
                let locale = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(lang));
                SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &locale)
            }
            None => SFSpeechRecognizer::init(SFSpeechRecognizer::alloc()),
        }
        .ok_or(SpeechError::LanguageNotSupported)?;
        if !recognizer.supportsOnDeviceRecognition() {
            log::info!("dictation: no on-device speech model for this language; nothing is sent to a server");
            return Err(SpeechError::Unavailable);
        }
        if !recognizer.isAvailable() {
            return Err(SpeechError::Unavailable);
        }
        recognizer.setQueue(&NSOperationQueue::mainQueue());
        let buffers = SFSpeechAudioBufferRecognitionRequest::new();
        buffers.setRequiresOnDeviceRecognition(true);
        buffers.setShouldReportPartialResults(request.interim);
        if buffers.respondsToSelector(sel!(setAddsPunctuation:)) {
            buffers.setAddsPunctuation(true);
        }
        let feed = buffers.clone();
        let mic = Mic::open(move |buffer, _| feed.appendAudioPCMBuffer(buffer))?;
        let handler = RcBlock::new(move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
            recognized(id, result.as_ref(), error.as_ref());
        });
        let task = recognizer.recognitionTaskWithRequest_resultHandler(&buffers, &handler);
        Ok(Live { mic, buffers, task, _recognizer: recognizer })
    }
}

/// A result or an error of session `id`'s task, on the main thread.
fn recognized(id: u64, result: Option<&SFSpeechRecognitionResult>, error: Option<&NSError>) {
    let Some(sink) = SPEECH.with(|s| s.borrow().as_ref().filter(|s| s.id == id).map(|s| s.sink.clone())) else {
        return;
    };
    if let Some(result) = result {
        // SAFETY: SFSpeechRecognitionResult's documented API.
        let (text, is_final) = unsafe { (result.bestTranscription().formattedString().to_string(), result.isFinal()) };
        SPEECH.with(|s| {
            if let Some(speech) = s.borrow_mut().as_mut().filter(|s| s.id == id) {
                speech.text = text.clone();
            }
        });
        sink.result(text, is_final);
        if is_final {
            finish(id, None);
            return;
        }
    }
    if let Some(error) = error {
        let (domain, code) = (error.domain().to_string(), error.code());
        let (stopping, text) = SPEECH.with(|s| s.borrow().as_ref().map(|s| (s.stopping, s.text.clone()))).unwrap_or_default();
        log::debug!("dictation ended: {domain} {code}");
        let error = crate::errors::apple(&domain, code, stopping);
        if error.is_none() && !text.is_empty() {
            sink.result(text, true);
        }
        finish(id, error);
    }
}

/// Stops listening: the recognizer finishes what it heard.
fn stop(id: u64) {
    let found = SPEECH.with(|s| {
        let mut s = s.borrow_mut();
        let speech = s.as_mut().filter(|s| s.id == id)?;
        speech.stopping = true;
        Some(speech.live.as_ref().map(|live| {
            live.mic.close();
            // SAFETY: Speech's documented API.
            unsafe { live.buffers.endAudio() };
        }))
    });
    match found {
        // Still asking the user: it ends when the answer comes.
        Some(None) | None => {}
        Some(Some(())) => {
            // A recognizer that never answers still ends the session.
            std::thread::spawn(move || {
                std::thread::sleep(STOP_LIMIT);
                on_main(move || {
                    let left = SPEECH.with(|s| s.borrow().as_ref().filter(|s| s.id == id).map(|s| (s.text.clone(), s.sink.clone())));
                    if let Some((text, sink)) = left {
                        if !text.is_empty() {
                            sink.result(text, true);
                        }
                        finish(id, None);
                    }
                });
            });
        }
    }
}

fn take(id: u64) -> Option<Speech> {
    SPEECH.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_ref().is_some_and(|s| s.id == id) { s.take() } else { None }
    })
}

fn close(speech: &Speech, cancel: bool) {
    if let Some(live) = &speech.live {
        live.mic.close();
        // SAFETY: Speech's documented API.
        unsafe {
            if cancel {
                live.task.cancel();
            } else {
                live.task.finish();
            }
        }
    }
}

fn finish(id: u64, error: Option<SpeechError>) {
    if let Some(speech) = take(id) {
        close(&speech, error.is_some());
        speech.sink.end(error);
    }
}

// ── Recording for the computer ───────────────────────────────────────

struct Tape {
    id: u64,
    sink: AudioSink,
    mic: Option<Mic>,
}

pub(crate) fn can_record() -> bool {
    true
}

struct TapeControl {
    id: Arc<Mutex<Option<u64>>>,
}

impl RecordingControl for TapeControl {
    fn stop(&mut self) {
        let id = self.id.clone();
        on_main(move || {
            if let Some(id) = *id.lock().unwrap_or_else(|e| e.into_inner()) {
                stop_recording(id, None);
            }
        });
    }

    fn abort(&mut self) {
        self.stop();
    }
}

pub(crate) fn record(sink: AudioSink) -> Box<dyn RecordingControl> {
    let control = TapeControl { id: Arc::default() };
    let slot = control.id.clone();
    on_main(move || {
        if sink.is_ended() {
            return;
        }
        let id = next_id();
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
        // One microphone: a session or recording left running ends.
        if let Some(old) = SPEECH.with(|s| s.borrow().as_ref().map(|s| s.id)) {
            finish(old, None);
        }
        end_recording();
        TAPE.with(|t| *t.borrow_mut() = Some(Tape { id, sink, mic: None }));
        ask_microphone(move |granted| {
            if !granted {
                stop_recording(id, Some(SpeechError::NotAllowed));
                return;
            }
            let Some(sink) = TAPE.with(|t| t.borrow().as_ref().filter(|t| t.id == id).map(|t| t.sink.clone())) else { return };
            if sink.is_ended() {
                stop_recording(id, None);
                return;
            }
            let feed = sink.clone();
            // SAFETY: the tap's buffers are the input node's float format.
            match Mic::open(move |buffer, rate| feed.push(&unsafe { mono(buffer) }, rate as u32)) {
                Ok(mic) => {
                    TAPE.with(|t| {
                        if let Some(tape) = t.borrow_mut().as_mut().filter(|t| t.id == id) {
                            tape.mic = Some(mic);
                        }
                    });
                    sink.listening();
                }
                Err(error) => stop_recording(id, Some(error)),
            }
        });
    });
    Box::new(control)
}

fn stop_recording(id: u64, error: Option<SpeechError>) {
    let tape = TAPE.with(|t| {
        let mut t = t.borrow_mut();
        if t.as_ref().is_some_and(|t| t.id == id) { t.take() } else { None }
    });
    if let Some(tape) = tape {
        if let Some(mic) = &tape.mic {
            mic.close();
        }
        tape.sink.end(error);
    }
}

fn end_recording() {
    if let Some(id) = TAPE.with(|t| t.borrow().as_ref().map(|t| t.id)) {
        stop_recording(id, None);
    }
}
