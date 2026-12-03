//! macOS: AVPlayer plays the video and its sound; an
//! AVPlayerItemVideoOutput (thread-safe) hands out BGRA pixel buffers,
//! which a pump thread copies into the slot while the video plays, or once
//! after it opens or seeks (the poster, the frame at the new place).

use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AllocAnyThread as _, MainThreadMarker, MainThreadOnly as _};
use objc2_av_foundation::{
    AVPlayer, AVPlayerItem, AVPlayerItemStatus, AVPlayerItemVideoOutput, AVPlayerTimeControlStatus,
};
use objc2_core_foundation::CFString;
use objc2_core_media::CMTime;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

use crate::{Error, Frame, Slot, Source, State, seconds};

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
}

/// How often the pump looks for a new frame while one is due: above any
/// video's frame rate, far below a core's worth of work.
const PUMP_EVERY: Duration = Duration::from_millis(4);
/// How long the pump waits for the frame after opening or seeking.
const WANT_FOR: Duration = Duration::from_secs(10);
/// Timescale for seeks: nanoseconds.
const TIMESCALE: i32 = 1_000_000_000;

pub(crate) fn available() -> bool {
    true
}

#[derive(Default)]
struct PumpState {
    playing: bool,
    /// Until when one frame is wanted while paused (after opening or a
    /// seek).
    want_until: Option<Instant>,
    stop: bool,
}

#[derive(Default)]
struct Pump {
    state: Mutex<PumpState>,
    wake: Condvar,
}

impl Pump {
    fn change(&self, f: impl FnOnce(&mut PumpState)) {
        f(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()));
        self.wake.notify_all();
    }

    /// Waits until a frame is due; false once stopped.
    fn wait_for_work(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if state.stop {
                return false;
            }
            if state.want_until.is_some_and(|until| until < Instant::now()) {
                state.want_until = None;
            }
            if state.playing || state.want_until.is_some() {
                return true;
            }
            state = self.wake.wait_timeout(state, Duration::from_millis(500)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

pub(crate) struct Backend {
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    pump: Arc<Pump>,
    thread: Option<JoinHandle<()>>,
}

fn url(source: &Source) -> Result<Retained<NSURL>, Error> {
    match source {
        Source::Url(address) => NSURL::URLWithString(&NSString::from_str(address)).ok_or_else(|| Error::BadSource(address.clone())),
        Source::File(path) => NSURL::from_file_path(path).ok_or_else(|| Error::BadSource(path.display().to_string())),
    }
}

fn cm_time(at: Duration) -> CMTime {
    // SAFETY: a plain C function on plain values.
    unsafe { CMTime::with_seconds(at.as_secs_f64(), TIMESCALE) }
}

fn time_seconds(time: CMTime) -> Option<Duration> {
    // SAFETY: as above.
    seconds(unsafe { time.seconds() })
}

/// Copies the pixel buffer's rows into a frame.
fn copy_frame(buffer: &CVPixelBuffer, time: Duration) -> Option<Frame> {
    let flags = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: the buffer is locked for the reads below and unlocked after;
    // the base address covers `bytes_per_row * height` bytes while locked.
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, flags) != 0 {
            return None;
        }
        let (width, height) = (CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer));
        let stride = CVPixelBufferGetBytesPerRow(buffer);
        let base = CVPixelBufferGetBaseAddress(buffer) as *const u8;
        let frame = if base.is_null() || width == 0 || height == 0 {
            None
        } else {
            let data = std::slice::from_raw_parts(base, stride * height);
            Frame::from_rows(width as u32, height as u32, stride, data, time)
        };
        CVPixelBufferUnlockBaseAddress(buffer, flags);
        frame
    }
}

/// The pump: copies new frames while one is due.
fn pump(output: Retained<AVPlayerItemVideoOutput>, pump: Arc<Pump>, slot: Arc<Slot>) {
    while pump.wait_for_work() {
        let got = autoreleasepool(|_| {
            // SAFETY: AVPlayerItemVideoOutput is thread-safe (Send + Sync);
            // the time comes from the host clock it expects.
            unsafe {
                let now = mach_absolute_time() as i64;
                let at = output.itemTimeForMachAbsoluteTime(now);
                if !output.hasNewPixelBufferForItemTime(at) {
                    return false;
                }
                let mut shown = at;
                let Some(buffer) = output.copyPixelBufferForItemTime_itemTimeForDisplay(at, &mut shown) else { return false };
                match copy_frame(&buffer, time_seconds(shown).unwrap_or_default()) {
                    Some(frame) => {
                        slot.put(frame);
                        true
                    }
                    None => false,
                }
            }
        });
        if got {
            pump.change(|s| s.want_until = None);
        }
        std::thread::sleep(PUMP_EVERY);
    }
}

impl Backend {
    pub(crate) fn open(source: &Source, slot: Arc<Slot>) -> Result<Backend, Error> {
        let mtm = MainThreadMarker::new().ok_or(Error::WrongThread)?;
        let url = url(source)?;
        // SAFETY: AVFoundation calls on the main thread with valid objects;
        // the attributes dictionary holds a CFString key (toll-free bridged
        // to NSString) and an NSNumber, as CVPixelBuffer.h documents.
        let (player, item, output) = unsafe {
            let item = AVPlayerItem::initWithURL(AVPlayerItem::alloc(mtm), &url);
            let key: &CFString = kCVPixelBufferPixelFormatTypeKey;
            let key: &NSString = &*(key as *const CFString as *const NSString);
            let format = NSNumber::numberWithUnsignedInt(kCVPixelFormatType_32BGRA);
            let value: &AnyObject = &format;
            let attributes = NSDictionary::<NSString, AnyObject>::from_slices(&[key], &[value]);
            let output = AVPlayerItemVideoOutput::initWithPixelBufferAttributes(AVPlayerItemVideoOutput::alloc(), Some(&attributes));
            item.addOutput(&output);
            let player = AVPlayer::initWithPlayerItem(AVPlayer::alloc(mtm), Some(&item));
            (player, item, output)
        };
        let pump = Arc::new(Pump::default());
        pump.change(|s| s.want_until = Some(Instant::now() + WANT_FOR));
        let thread = {
            let pump = pump.clone();
            std::thread::Builder::new()
                .name("video frames".into())
                .spawn(move || self::pump(output, pump, slot))
                .map_err(|e| Error::Backend(e.to_string()))?
        };
        Ok(Backend { player, item, pump, thread: Some(thread) })
    }

    fn ended(&self) -> bool {
        // SAFETY: main-thread reads of the player's own properties.
        let (rate, at) = unsafe { (self.player.rate(), self.player.currentTime()) };
        rate == 0. && matches!((time_seconds(at), self.duration()), (Some(at), Some(length)) if length > Duration::ZERO && at + Duration::from_millis(30) >= length)
    }

    pub(crate) fn play(&self) {
        if self.ended() {
            self.seek(Duration::ZERO);
        }
        // SAFETY: main thread (the type isn't Send).
        unsafe { self.player.play() };
        self.pump.change(|s| s.playing = true);
    }

    pub(crate) fn pause(&self) {
        // SAFETY: as above.
        unsafe { self.player.pause() };
        self.pump.change(|s| s.playing = false);
    }

    pub(crate) fn seek(&self, to: Duration) {
        let zero = cm_time(Duration::ZERO);
        // SAFETY: as above. Exact seeking: a scrubbed video shows the frame
        // under the thumb.
        unsafe { self.player.seekToTime_toleranceBefore_toleranceAfter(cm_time(to), zero, zero) };
        self.pump.change(|s| s.want_until = Some(Instant::now() + WANT_FOR));
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        // SAFETY: as above.
        unsafe { self.player.setMuted(muted) };
    }

    pub(crate) fn set_volume(&self, volume: f32) {
        // SAFETY: as above.
        unsafe { self.player.setVolume(volume) };
    }

    pub(crate) fn duration(&self) -> Option<Duration> {
        // SAFETY: as above.
        time_seconds(unsafe { self.item.duration() })
    }

    pub(crate) fn position(&self) -> Duration {
        // SAFETY: as above.
        time_seconds(unsafe { self.player.currentTime() }).unwrap_or_default()
    }

    pub(crate) fn state(&self) -> State {
        // SAFETY: as above.
        let (status, control) = unsafe { (self.item.status(), self.player.timeControlStatus()) };
        match status {
            AVPlayerItemStatus::Failed => {
                // SAFETY: as above.
                let error = unsafe { self.item.error() };
                State::Failed(error.map(|e| e.localizedDescription().to_string()).unwrap_or_else(|| "The video can’t be played.".into()))
            }
            AVPlayerItemStatus::ReadyToPlay => match control {
                AVPlayerTimeControlStatus::Playing => State::Playing,
                AVPlayerTimeControlStatus::WaitingToPlayAtSpecifiedRate => State::Buffering,
                _ if self.ended() => State::Ended,
                _ => State::Paused,
            },
            _ => State::Loading,
        }
    }

    pub(crate) fn size(&self) -> Option<(u32, u32)> {
        // SAFETY: as above.
        let size = unsafe { self.item.presentationSize() };
        (size.width >= 1. && size.height >= 1.).then(|| (size.width.round() as u32, size.height.round() as u32))
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.pump.change(|s| s.stop = true);
        // SAFETY: main thread; the item leaves the player so nothing keeps
        // decoding or playing sound.
        unsafe {
            self.player.pause();
            self.player.replaceCurrentItemWithPlayerItem(None);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
