//! The microphone, recorded for dictation on the paired computer: mono
//! samples at the platform's rate, kept in memory until the user is done
//! (the app converts them to 16 kHz for the host). Never written to disk.
//!
//! One recording runs at a time, as one speech session does: the
//! microphone is one. A platform's part reports to an [`AudioSink`]; the
//! app holds the [`Recording`]. Headless runs record through the fake
//! `"orbit-mobile-voice/recorder"` ([`crate::fake`]), any embedding through
//! [`set_recorder_backend`].

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::task::{Context, Poll, Waker};

pub use nsh_extra::speech::SpeechError;

/// What a recording heard, at the rate it was heard.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Captured {
    /// Mono samples in -1..1.
    pub samples: Vec<f32>,
    /// Hz; 0 when nothing was heard.
    pub rate: u32,
}

#[derive(Default)]
struct State {
    captured: Captured,
    listening: bool,
    /// Set once: how the recording ended.
    end: Option<Option<SpeechError>>,
    waker: Option<Waker>,
}

/// Where a platform reports a recording, from any thread.
#[derive(Clone, Default)]
pub struct AudioSink(Arc<Mutex<State>>);

impl std::fmt::Debug for AudioSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioSink").field("ended", &self.is_ended()).finish()
    }
}

impl AudioSink {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The microphone is on.
    pub fn listening(&self) {
        let mut state = self.state();
        if state.end.is_none() {
            state.listening = true;
        }
    }

    /// Mono `samples` at `rate` Hz. A rate that changes midway (another
    /// microphone) starts the recording over at the new rate: mixing rates
    /// would garble it.
    pub fn push(&self, samples: &[f32], rate: u32) {
        let mut state = self.state();
        if state.end.is_some() || rate == 0 {
            return;
        }
        if state.captured.rate != rate {
            state.captured = Captured { samples: Vec::new(), rate };
        }
        state.captured.samples.extend_from_slice(samples);
    }

    /// Ends the recording, with `error` when it failed. Only the first end
    /// counts; whether this one did.
    pub fn end(&self, error: Option<SpeechError>) -> bool {
        let waker = {
            let mut state = self.state();
            if state.end.is_some() {
                return false;
            }
            state.end = Some(error);
            state.listening = false;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        true
    }

    pub fn is_ended(&self) -> bool {
        self.state().end.is_some()
    }

    /// Seconds heard so far.
    pub fn seconds(&self) -> f64 {
        let state = self.state();
        if state.captured.rate == 0 { 0.0 } else { state.captured.samples.len() as f64 / f64::from(state.captured.rate) }
    }
}

/// A recording a platform runs: it takes the call to its own thread and
/// never blocks.
pub trait RecordingControl: Send {
    /// Stops the microphone; the platform ends the sink once what it heard
    /// is in.
    fn stop(&mut self);
    /// Stops the microphone at once; the sink already ended.
    fn abort(&mut self);
}

/// Records in place of the platform (a test's fake, an embedding's own).
pub trait RecorderBackend: Send + Sync {
    fn available(&self) -> bool {
        true
    }
    fn start(&self, sink: AudioSink) -> Box<dyn RecordingControl>;
}

static BACKEND: RwLock<Option<Arc<dyn RecorderBackend>>> = RwLock::new(None);

/// Records with `backend` from now on (`None`: the platform again).
pub fn set_recorder_backend(backend: Option<Arc<dyn RecorderBackend>>) {
    *BACKEND.write().unwrap_or_else(|e| e.into_inner()) = backend;
}

fn backend() -> Option<Arc<dyn RecorderBackend>> {
    BACKEND.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether this device can record for the computer.
pub fn can_record() -> bool {
    match backend() {
        Some(backend) => backend.available(),
        None => crate::platform::can_record(),
    }
}

/// The recording running, replaced by the next.
static RUNNING: Mutex<Option<(AudioSink, Box<dyn RecordingControl>)>> = Mutex::new(None);

/// Starts recording the microphone (the system asks for it the first
/// time). A recording already running ends without an error, with what it
/// had.
pub fn record() -> Recording {
    let sink = AudioSink::default();
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((old, mut control)) = running.take()
        && !old.is_ended()
    {
        control.stop();
    }
    let control = match backend() {
        Some(backend) => backend.start(sink.clone()),
        None => crate::platform::record(sink.clone()),
    };
    *running = Some((sink.clone(), control));
    Recording { sink }
}

fn with_control(sink: &AudioSink, f: impl FnOnce(&mut dyn RecordingControl)) {
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((s, control)) = running.as_mut()
        && Arc::ptr_eq(&s.0, &sink.0)
    {
        f(control.as_mut());
    }
}

/// A recording the app holds. Dropping it without [`Self::finish`] aborts
/// it.
#[must_use = "a dropped recording is aborted"]
pub struct Recording {
    sink: AudioSink,
}

impl std::fmt::Debug for Recording {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recording").field("sink", &self.sink).finish()
    }
}

impl Recording {
    /// Seconds heard so far.
    pub fn seconds(&self) -> f64 {
        self.sink.seconds()
    }

    /// Whether the microphone is on (the user allowed it).
    pub fn is_listening(&self) -> bool {
        self.sink.state().listening
    }

    /// Whether it ended on its own (refused, the microphone lost).
    pub fn has_ended(&self) -> bool {
        self.sink.is_ended()
    }

    /// Stops the microphone: what it heard, or why it failed.
    pub fn finish(self) -> Finished {
        with_control(&self.sink, |c| c.stop());
        let sink = self.sink.clone();
        std::mem::forget(self);
        Finished { sink }
    }

    /// Stops at once, dropping what was heard.
    pub fn abort(self) {
        drop(self);
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if self.sink.end(None) {
            with_control(&self.sink, |c| c.abort());
        }
    }
}

/// The end of a recording ([`Recording::finish`]).
pub struct Finished {
    sink: AudioSink,
}

impl Future for Finished {
    type Output = Result<Captured, SpeechError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.sink.state();
        match state.end {
            Some(Some(error)) => Poll::Ready(Err(error)),
            Some(None) => Poll::Ready(Ok(std::mem::take(&mut state.captured))),
            None => {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sink_keeps_one_rate_and_ends_once() {
        let sink = AudioSink::default();
        sink.listening();
        sink.push(&[0.1, 0.2], 48_000);
        sink.push(&[0.3], 48_000);
        assert_eq!(sink.state().captured.samples, vec![0.1, 0.2, 0.3]);
        // Another microphone at another rate starts over.
        sink.push(&[0.5; 16], 16_000);
        assert_eq!(sink.state().captured, Captured { samples: vec![0.5; 16], rate: 16_000 });
        assert_eq!(sink.seconds(), 0.001);
        assert!(sink.end(None));
        assert!(!sink.end(Some(SpeechError::Failed)));
        sink.push(&[1.0], 16_000);
        assert_eq!(sink.state().captured.samples.len(), 16);
    }

    #[test]
    fn finished_waits_for_the_end() {
        use std::task::Wake;
        struct Count(Mutex<u32>);
        impl Wake for Count {
            fn wake(self: Arc<Self>) {
                *self.0.lock().unwrap() += 1;
            }
        }
        let count = Arc::new(Count(Mutex::new(0)));
        let waker = Waker::from(count.clone());
        let mut cx = Context::from_waker(&waker);
        let sink = AudioSink::default();
        let mut finished = Finished { sink: sink.clone() };
        assert!(Pin::new(&mut finished).poll(&mut cx).is_pending());
        sink.push(&[0.25], 8_000);
        sink.end(None);
        assert_eq!(*count.0.lock().unwrap(), 1);
        assert_eq!(Pin::new(&mut finished).poll(&mut cx), Poll::Ready(Ok(Captured { samples: vec![0.25], rate: 8_000 })));
        let failed = AudioSink::default();
        failed.end(Some(SpeechError::NotAllowed));
        assert_eq!(Pin::new(&mut Finished { sink: failed }).poll(&mut cx), Poll::Ready(Err(SpeechError::NotAllowed)));
    }
}
