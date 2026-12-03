//! Android: the on-device `SpeechRecognizer`
//! (`SpeechRecognizer.createOnDeviceSpeechRecognizer`, Android 12+, when
//! `isOnDeviceRecognitionAvailable`), and `AudioRecord` at 16 kHz for the
//! computer. Both through JNI; the recognizer's listener and the posts to
//! the UI thread are Java proxies of Rust (`nsh::proxy`), so no Kotlin or
//! Java is shipped.
//!
//! The recognizer Android picks by default may be an online service, so it
//! is never used: without the on-device one (older Android, a device
//! without its model) a session ends `Unavailable` and the app offers the
//! computer. `RECORD_AUDIO` is asked first (`nsh::permissions`); the
//! manifest entry is nsh-extra's `speech` declaration.

use std::cell::RefCell;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use nsh::jni::JNIEnv;
use nsh::jni::errors::Result as JniResult;
use nsh::jni::objects::{GlobalRef, JObject, JObjectArray, JShortArray, JString, JValue};
use nsh::permissions::{self, Permission};
use nsh::proxy::{self, Proxy};
use nsh_extra::speech::{SpeechControl, SpeechError, SpeechRequest, SpeechSink};

use crate::recorder::{AudioSink, RecordingControl};

const RECORD_AUDIO: &str = "android.permission.RECORD_AUDIO";
/// `Build.VERSION_CODES.S`: the first with on-device recognizers.
const ANDROID_12: i32 = 31;
/// The rate the recording asks for: what the host takes, so nothing is
/// resampled.
const RATE: i32 = 16_000;
/// `MediaRecorder.AudioSource.VOICE_RECOGNITION`.
const VOICE_RECOGNITION: i32 = 6;
/// `AudioFormat.CHANNEL_IN_MONO`, `AudioFormat.ENCODING_PCM_16BIT`.
const CHANNEL_IN_MONO: i32 = 16;
const PCM_16BIT: i32 = 2;
/// `AudioRecord.STATE_INITIALIZED`.
const INITIALIZED: i32 = 1;
const STOP_LIMIT_MS: i64 = 3000;

thread_local! {
    /// The session running, on the UI thread.
    static SPEECH: RefCell<Option<Speech>> = const { RefCell::new(None) };
}

/// The application `Context`.
fn context() -> JObject<'static> {
    // SAFETY: NSH sets the process's application context, a global
    // reference it keeps, before an app's code runs.
    unsafe { JObject::from_raw(ndk_context::android_context().context().cast()) }
}

fn sdk(env: &mut JNIEnv<'_>) -> JniResult<i32> {
    env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?.i()
}

fn on_device_available(env: &mut JNIEnv<'_>) -> JniResult<bool> {
    if sdk(env)? < ANDROID_12 {
        return Ok(false);
    }
    env.call_static_method(
        "android/speech/SpeechRecognizer",
        "isOnDeviceRecognitionAvailable",
        "(Landroid/content/Context;)Z",
        &[JValue::Object(&context())],
    )?
    .z()
}

pub(crate) fn can_recognize() -> bool {
    nsh::with_env(on_device_available).unwrap_or(false)
}

pub(crate) fn can_record() -> bool {
    true
}

/// Runs `then` once the user allowed the microphone (asked the first
/// time), or with why not; on a thread of its own when the prompt shows.
fn with_microphone(then: impl FnOnce(Result<(), SpeechError>) + Send + 'static) {
    match permissions::state(RECORD_AUDIO) {
        Ok(Permission::Granted) => then(Ok(())),
        Ok(Permission::Default) => {
            let asking = permissions::request(&[RECORD_AUDIO]);
            std::thread::spawn(move || match block_on(asking) {
                Ok(states) if states.first() == Some(&Permission::Granted) => then(Ok(())),
                _ => then(Err(SpeechError::NotAllowed)),
            });
        }
        Ok(Permission::Undeclared) => {
            log::error!("dictation needs {RECORD_AUDIO} in the manifest (nsh-extra's `speech` feature declares it)");
            then(Err(SpeechError::NotAllowed));
        }
        _ => then(Err(SpeechError::NotAllowed)),
    }
}

// ── Recognition ──────────────────────────────────────────────────────

struct Speech {
    id: u64,
    sink: SpeechSink,
    interim: bool,
    recognizer: GlobalRef,
    _listener: Proxy,
    stopping: bool,
    text: String,
}

struct Control {
    id: u64,
    stop_asked: Arc<AtomicBool>,
}

impl SpeechControl for Control {
    fn stop(&mut self) {
        self.stop_asked.store(true, Ordering::Release);
        let id = self.id;
        on_ui(0, move |env| stop(env, id));
    }

    fn abort(&mut self) {
        let id = self.id;
        on_ui(0, move |env| {
            if let Some(speech) = take(id) {
                close(env, &speech, "cancel");
            }
        });
    }
}

pub(crate) fn recognize(request: SpeechRequest, sink: SpeechSink) -> Box<dyn SpeechControl> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let control = Control { id: NEXT.fetch_add(1, Ordering::Relaxed), stop_asked: Arc::default() };
    let (id, stop_asked) = (control.id, control.stop_asked.clone());
    with_microphone(move |allowed| match allowed {
        Err(error) => {
            sink.end(Some(error));
        }
        Ok(()) => on_ui(0, move |env| {
            if sink.is_ended() {
                return;
            }
            if stop_asked.load(Ordering::Acquire) {
                sink.end(None);
                return;
            }
            if let Some(old) = SPEECH.with(|s| s.borrow().as_ref().map(|s| s.id)) {
                finish(env, old, None);
            }
            match open(env, id, &request) {
                Ok(Some((recognizer, listener))) => SPEECH.with(|s| {
                    *s.borrow_mut() = Some(Speech { id, sink, interim: request.interim, recognizer, _listener: listener, stopping: false, text: String::new() })
                }),
                Ok(None) => {
                    log::info!("dictation: no on-device recognizer; nothing is sent to an online one");
                    sink.end(Some(SpeechError::Unavailable));
                }
                Err(error) => {
                    log::warn!("dictation can't start: {error}");
                    let _ = env.exception_clear();
                    sink.end(Some(SpeechError::Failed));
                }
            }
        }),
    });
    Box::new(control)
}

/// The on-device recognizer listening for session `id`; `None` without
/// one.
fn open(env: &mut JNIEnv<'_>, id: u64, request: &SpeechRequest) -> JniResult<Option<(GlobalRef, Proxy)>> {
    if !on_device_available(env)? {
        return Ok(None);
    }
    let recognizer = env
        .call_static_method(
            "android/speech/SpeechRecognizer",
            "createOnDeviceSpeechRecognizer",
            "(Landroid/content/Context;)Landroid/speech/SpeechRecognizer;",
            &[JValue::Object(&context())],
        )?
        .l()?;
    if recognizer.is_null() {
        return Ok(None);
    }
    let recognizer = env.new_global_ref(recognizer)?;
    let listener = proxy::implement(env, &["android.speech.RecognitionListener"], move |env, method, args| {
        heard(env, id, method, args)?;
        Ok(None)
    })?;
    env.call_method(&recognizer, "setRecognitionListener", "(Landroid/speech/RecognitionListener;)V", &[JValue::Object(listener.as_obj())])?;
    let intent = intent(env, request)?;
    env.call_method(&recognizer, "startListening", "(Landroid/content/Intent;)V", &[JValue::Object(&intent)])?;
    Ok(Some((recognizer, listener)))
}

fn intent<'a>(env: &mut JNIEnv<'a>, request: &SpeechRequest) -> JniResult<JObject<'a>> {
    let action = env.new_string("android.speech.action.RECOGNIZE_SPEECH")?;
    let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", &[JValue::Object(&action)])?;
    let put = |env: &mut JNIEnv<'a>, key: &str, value: JValue<'_, '_>, signature: &str| -> JniResult<()> {
        let key = env.new_string(key)?;
        env.call_method(&intent, "putExtra", signature, &[JValue::Object(&key), value])?;
        Ok(())
    };
    let free_form = env.new_string("free_form")?;
    put(env, "android.speech.extra.LANGUAGE_MODEL", JValue::Object(&free_form), "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;")?;
    if let Some(lang) = &request.lang {
        let lang = env.new_string(lang)?;
        put(env, "android.speech.extra.LANGUAGE", JValue::Object(&lang), "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;")?;
    }
    put(env, "android.speech.extra.PARTIAL_RESULTS", JValue::Bool(request.interim.into()), "(Ljava/lang/String;Z)Landroid/content/Intent;")?;
    // Belt and braces: the on-device service never goes online anyway.
    put(env, "android.speech.extra.PREFER_OFFLINE", JValue::Bool(1), "(Ljava/lang/String;Z)Landroid/content/Intent;")?;
    Ok(intent)
}

/// The listener's `method` for session `id`, on the UI thread.
fn heard(env: &mut JNIEnv<'_>, id: u64, method: &str, args: &JObjectArray<'_>) -> JniResult<()> {
    let Some((sink, interim)) = SPEECH.with(|s| s.borrow().as_ref().filter(|s| s.id == id).map(|s| (s.sink.clone(), s.interim))) else {
        return Ok(());
    };
    match method {
        "onReadyForSpeech" => {
            sink.start();
        }
        "onPartialResults" if interim => {
            if let Some(text) = best(env, args)?.filter(|t| !t.is_empty()) {
                remember(id, &text);
                sink.result(text, false);
            }
        }
        "onResults" => {
            let text = match best(env, args)? {
                Some(text) => text,
                None => SPEECH.with(|s| s.borrow().as_ref().map(|s| s.text.clone())).unwrap_or_default(),
            };
            if text.is_empty() {
                finish(env, id, Some(SpeechError::NoSpeech));
            } else {
                sink.result(text, true);
                finish(env, id, None);
            }
        }
        "onError" => {
            let code = match env.get_object_array_element(args, 0) {
                Ok(code) if !code.is_null() => env.call_method(&code, "intValue", "()I", &[])?.i()?,
                _ => 0,
            };
            let (stopping, text) = SPEECH.with(|s| s.borrow().as_ref().map(|s| (s.stopping, s.text.clone()))).unwrap_or_default();
            let error = crate::errors::android(code, stopping, !text.is_empty());
            if error.is_none() && !text.is_empty() {
                sink.result(text, true);
            }
            finish(env, id, error);
        }
        _ => {}
    }
    Ok(())
}

/// The first transcript of the results `Bundle` in `args`.
fn best(env: &mut JNIEnv<'_>, args: &JObjectArray<'_>) -> JniResult<Option<String>> {
    if args.is_null() {
        return Ok(None);
    }
    let bundle = env.get_object_array_element(args, 0)?;
    if bundle.is_null() {
        return Ok(None);
    }
    let key = env.new_string("results_recognition")?;
    let list = env.call_method(&bundle, "getStringArrayList", "(Ljava/lang/String;)Ljava/util/ArrayList;", &[JValue::Object(&key)])?.l()?;
    if list.is_null() || env.call_method(&list, "size", "()I", &[])?.i()? == 0 {
        return Ok(None);
    }
    let first = env.call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(0)])?.l()?;
    if first.is_null() {
        return Ok(None);
    }
    Ok(Some(env.get_string(&JString::from(first))?.into()))
}

fn remember(id: u64, text: &str) {
    SPEECH.with(|s| {
        if let Some(speech) = s.borrow_mut().as_mut().filter(|s| s.id == id) {
            speech.text = text.to_owned();
        }
    });
}

fn stop(env: &mut JNIEnv<'_>, id: u64) {
    let recognizer = SPEECH.with(|s| {
        let mut s = s.borrow_mut();
        let speech = s.as_mut().filter(|s| s.id == id)?;
        speech.stopping = true;
        Some(speech.recognizer.clone())
    });
    let Some(recognizer) = recognizer else { return };
    if env.call_method(&recognizer, "stopListening", "()V", &[]).is_err() {
        let _ = env.exception_clear();
    }
    on_ui(STOP_LIMIT_MS, move |env| {
        let left = SPEECH.with(|s| s.borrow().as_ref().filter(|s| s.id == id).map(|s| (s.text.clone(), s.sink.clone())));
        if let Some((text, sink)) = left {
            if !text.is_empty() {
                sink.result(text, true);
            }
            finish(env, id, None);
        }
    });
}

fn take(id: u64) -> Option<Speech> {
    SPEECH.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_ref().is_some_and(|s| s.id == id) { s.take() } else { None }
    })
}

fn close(env: &mut JNIEnv<'_>, speech: &Speech, how: &str) {
    let closed = env.call_method(&speech.recognizer, how, "()V", &[]).and_then(|_| env.call_method(&speech.recognizer, "destroy", "()V", &[]));
    if closed.is_err() {
        let _ = env.exception_clear();
    }
}

fn finish(env: &mut JNIEnv<'_>, id: u64, error: Option<SpeechError>) {
    if let Some(speech) = take(id) {
        close(env, &speech, "stopListening");
        speech.sink.end(error);
    }
}

/// Runs `f` on the UI thread `ms` from now: a `Runnable` proxy posted to
/// the main looper, kept until it ran.
fn on_ui(ms: i64, f: impl FnOnce(&mut JNIEnv<'_>) + Send + 'static) {
    let posted = nsh::with_env(|env| {
        let task = Mutex::new(Some(f));
        let keep: Arc<Mutex<Option<Proxy>>> = Arc::default();
        let kept = keep.clone();
        let runnable = proxy::implement(env, &["java.lang.Runnable"], move |env, _, _| {
            if let Some(f) = task.lock().unwrap_or_else(|e| e.into_inner()).take() {
                f(env);
            }
            kept.lock().unwrap_or_else(|e| e.into_inner()).take();
            Ok(None)
        })?;
        let looper = env.call_static_method("android/os/Looper", "getMainLooper", "()Landroid/os/Looper;", &[])?.l()?;
        let handler = env.new_object("android/os/Handler", "(Landroid/os/Looper;)V", &[JValue::Object(&looper)])?;
        let object = env.new_local_ref(runnable.as_obj())?;
        *keep.lock().unwrap_or_else(|e| e.into_inner()) = Some(runnable);
        let posted = env
            .call_method(&handler, "postDelayed", "(Ljava/lang/Runnable;J)Z", &[JValue::Object(&object), JValue::Long(ms)])
            .and_then(|p| p.z());
        if !matches!(posted, Ok(true)) {
            keep.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        posted
    });
    if !matches!(posted, Ok(true)) {
        log::error!("dictation: nothing could be posted to the UI thread");
    }
}

// ── Recording for the computer ───────────────────────────────────────

struct TapeControl {
    stop: Arc<AtomicBool>,
}

impl RecordingControl for TapeControl {
    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }

    fn abort(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub(crate) fn record(sink: AudioSink) -> Box<dyn RecordingControl> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    with_microphone(move |allowed| match allowed {
        Err(error) => {
            sink.end(Some(error));
        }
        Ok(()) => {
            std::thread::spawn(move || {
                let result = nsh::with_env(|env| capture(env, &sink, &flag));
                match result {
                    Ok(None) => sink.end(None),
                    Ok(Some(error)) => sink.end(Some(error)),
                    Err(error) => {
                        log::warn!("dictation: the recording failed: {error}");
                        sink.end(Some(SpeechError::AudioCapture))
                    }
                };
            });
        }
    });
    Box::new(TapeControl { stop })
}

/// Records into `sink` until `stop`, on this thread; why it couldn't.
fn capture(env: &mut JNIEnv<'_>, sink: &AudioSink, stop: &AtomicBool) -> JniResult<Option<SpeechError>> {
    let min = env
        .call_static_method("android/media/AudioRecord", "getMinBufferSize", "(III)I", &[JValue::Int(RATE), JValue::Int(CHANNEL_IN_MONO), JValue::Int(PCM_16BIT)])?
        .i()?;
    if min <= 0 {
        return Ok(Some(SpeechError::AudioCapture));
    }
    let bytes = min.max(RATE / 5 * 2);
    let record = env.new_object(
        "android/media/AudioRecord",
        "(IIIII)V",
        &[JValue::Int(VOICE_RECOGNITION), JValue::Int(RATE), JValue::Int(CHANNEL_IN_MONO), JValue::Int(PCM_16BIT), JValue::Int(bytes)],
    )?;
    if env.call_method(&record, "getState", "()I", &[])?.i()? != INITIALIZED {
        let _ = env.call_method(&record, "release", "()V", &[]);
        return Ok(Some(SpeechError::AudioCapture));
    }
    env.call_method(&record, "startRecording", "()V", &[])?;
    sink.listening();
    let frames = bytes / 2;
    let buffer: JShortArray<'_> = env.new_short_array(frames)?;
    let mut shorts = vec![0i16; frames as usize];
    let mut samples = Vec::with_capacity(frames as usize);
    let mut failed = None;
    while !stop.load(Ordering::Acquire) && !sink.is_ended() {
        let read = env.call_method(&record, "read", "([SII)I", &[JValue::Object(&buffer), JValue::Int(0), JValue::Int(frames)])?.i()?;
        if read < 0 {
            failed = Some(SpeechError::AudioCapture);
            break;
        }
        let read = read as usize;
        env.get_short_array_region(&buffer, 0, &mut shorts[..read])?;
        samples.clear();
        samples.extend(shorts[..read].iter().map(|s| f32::from(*s) / 32768.0));
        sink.push(&samples, RATE as u32);
    }
    let _ = env.call_method(&record, "stop", "()V", &[]);
    let _ = env.call_method(&record, "release", "()V", &[]);
    Ok(failed)
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
        std::thread::park();
    }
}
