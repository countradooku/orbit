//! Windows: Media Foundation's media engine (`IMFMediaEngine`) in
//! frame-server mode. It decodes (hardware where the system can) and plays
//! the sound itself; a pump thread asks it for each new frame
//! (`OnVideoStreamTick`) and copies it into a WIC bitmap
//! (`TransferVideoFrame`), then into the slot.
//!
//! Type-checked against the Windows target (`cargo check --target
//! x86_64-pc-windows-msvc`), not run: Orbit's tests run on macOS.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{RECT, RPC_E_CHANGED_MODE, S_OK};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmap, IWICImagingFactory, WICBitmapCacheOnLoad, WICBitmapLockRead,
    WICRect,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFMediaEngine, IMFMediaEngineClassFactory, IMFMediaEngineNotify,
    IMFMediaEngineNotify_Impl, MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_EVENT, MF_MEDIA_ENGINE_EVENT_ERROR,
    MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA, MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC, MF_MEDIA_ENGINE_READY_HAVE_FUTURE_DATA,
    MF_MEDIA_ENGINE_READY_HAVE_METADATA, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION, MFCreateAttributes, MFSTARTUP_FULL,
    MFStartup,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::core::{BSTR, Interface as _, implement};

use crate::{Error, Frame, Slot, Source, State, seconds};

const PUMP_EVERY: Duration = Duration::from_millis(4);
const WANT_FOR: Duration = Duration::from_secs(10);

fn startup() -> bool {
    static START: Once = Once::new();
    static OK: AtomicBool = AtomicBool::new(false);
    START.call_once(|| {
        // SAFETY: Media Foundation's process-wide start, once.
        let ok = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.is_ok();
        if !ok {
            log::warn!("video: Media Foundation didn't start");
        }
        OK.store(ok, Ordering::Relaxed);
    });
    OK.load(Ordering::Relaxed)
}

/// COM on this thread: the multithreaded apartment, or whatever the thread
/// already joined (GPUI's UI thread is single-threaded; the media engine
/// is free-threaded either way).
fn com() {
    // SAFETY: plain COM initialisation; a thread already in another
    // apartment answers RPC_E_CHANGED_MODE, which is fine.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        log::debug!("video: CoInitializeEx: {hr:?}");
    }
}

pub(crate) fn available() -> bool {
    startup()
}

/// What the engine reported.
#[derive(Default)]
struct Events {
    metadata: AtomicBool,
    error: AtomicBool,
}

#[implement(IMFMediaEngineNotify)]
struct Notify {
    events: Arc<Events>,
    pump: Arc<Pump>,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, _param2: u32) -> windows::core::Result<()> {
        match MF_MEDIA_ENGINE_EVENT(event as i32) {
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => {
                self.events.metadata.store(true, Ordering::Relaxed);
                self.pump.change(|s| s.want_until = Some(Instant::now() + WANT_FOR));
            }
            MF_MEDIA_ENGINE_EVENT_ERROR => self.events.error.store(true, Ordering::Relaxed),
            _ => {}
        }
        Ok(())
    }
}

#[derive(Default)]
struct PumpState {
    playing: bool,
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

/// The media engine, handed to the pump thread: it is free-threaded.
#[derive(Clone)]
struct Engine(IMFMediaEngine);

// SAFETY: IMFMediaEngine is documented as callable from any thread.
unsafe impl Send for Engine {}

/// A file's `file:///` address, with the characters a URL can't carry
/// escaped.
fn file_url(path: &std::path::Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    let mut out = String::from("file:///");
    for c in text.trim_start_matches('/').chars() {
        match c {
            ' ' => out.push_str("%20"),
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            c => out.push(c),
        }
    }
    out
}

/// Copies the engine's current frame through `bitmap` (made again when the
/// size changes).
fn transfer(engine: &IMFMediaEngine, wic: &IWICImagingFactory, bitmap: &mut Option<(IWICBitmap, u32, u32)>) -> Option<Frame> {
    // SAFETY: COM calls on live interfaces; the lock covers the reads of
    // `stride * height` bytes below.
    unsafe {
        let (mut width, mut height) = (0u32, 0u32);
        engine.GetNativeVideoSize(Some(&mut width), Some(&mut height)).ok()?;
        if width == 0 || height == 0 {
            return None;
        }
        if bitmap.as_ref().is_none_or(|(_, w, h)| (*w, *h) != (width, height)) {
            let made = wic.CreateBitmap(width, height, &GUID_WICPixelFormat32bppBGRA, WICBitmapCacheOnLoad).ok()?;
            *bitmap = Some((made, width, height));
        }
        let (target, _, _) = bitmap.as_ref()?;
        let rect = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
        engine.TransferVideoFrame(target, None, &rect, None).ok()?;
        let area = WICRect { X: 0, Y: 0, Width: width as i32, Height: height as i32 };
        let lock = target.Lock(&area, WICBitmapLockRead.0 as u32).ok()?;
        let stride = lock.GetStride().ok()? as usize;
        let (mut size, mut data) = (0u32, std::ptr::null_mut::<u8>());
        lock.GetDataPointer(&mut size, &mut data).ok()?;
        if data.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(data, size as usize);
        let time = seconds(engine.GetCurrentTime()).unwrap_or_default();
        let mut frame = Frame::from_rows(width, height, stride, bytes, time)?;
        // The engine leaves alpha undefined in BGRX output: opaque it.
        let mut pixels = std::mem::take(&mut frame.bgra);
        for alpha in pixels.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        frame.bgra = pixels;
        Some(frame)
    }
}

fn pump(engine: Engine, pump: Arc<Pump>, slot: Arc<Slot>) {
    com();
    // SAFETY: COM object creation on a COM thread.
    let wic: IWICImagingFactory = match unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) } {
        Ok(wic) => wic,
        Err(err) => {
            log::warn!("video: no WIC factory: {err}");
            return;
        }
    };
    let engine = engine.0;
    let mut bitmap = None;
    while pump.wait_for_work() {
        let mut pts = 0i64;
        // SAFETY: the raw call tells S_OK (a new frame) from S_FALSE (none),
        // which the wrapper's Result can't.
        let fresh = unsafe { (engine.vtable().OnVideoStreamTick)(engine.as_raw(), &mut pts) } == S_OK;
        if fresh && let Some(frame) = transfer(&engine, &wic, &mut bitmap) {
            slot.put(frame);
            pump.change(|s| s.want_until = None);
        }
        std::thread::sleep(PUMP_EVERY);
    }
}

pub(crate) struct Backend {
    engine: IMFMediaEngine,
    events: Arc<Events>,
    pump: Arc<Pump>,
    thread: Option<JoinHandle<()>>,
}

impl Backend {
    pub(crate) fn open(source: &Source, slot: Arc<Slot>) -> Result<Backend, Error> {
        if !startup() {
            return Err(Error::Unsupported);
        }
        com();
        let url = match source {
            Source::Url(address) => address.clone(),
            Source::File(path) => file_url(path),
        };
        let events = Arc::new(Events::default());
        let pump = Arc::new(Pump::default());
        let failed = |e: windows::core::Error| Error::Backend(format!("Windows couldn’t open the video ({e})."));
        // SAFETY: COM calls with live interfaces; the attribute store holds
        // the callback for the engine's life.
        let engine = unsafe {
            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER).map_err(failed)?;
            let mut attributes: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attributes, 2).map_err(failed)?;
            let attributes = attributes.ok_or_else(|| Error::Backend("Windows couldn’t open the video.".into()))?;
            let notify: IMFMediaEngineNotify = Notify { events: events.clone(), pump: pump.clone() }.into();
            attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify).map_err(failed)?;
            // Frame-server mode: no window, frames on request.
            attributes.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32).map_err(failed)?;
            let engine = factory.CreateInstance(0, &attributes).map_err(failed)?;
            engine.SetPreload(MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC).map_err(failed)?;
            engine.SetSource(&BSTR::from(url.as_str())).map_err(failed)?;
            engine
        };
        let thread = {
            let (engine, pump) = (Engine(engine.clone()), pump.clone());
            std::thread::Builder::new()
                .name("video frames".into())
                .spawn(move || self::pump(engine, pump, slot))
                .map_err(|e| Error::Backend(e.to_string()))?
        };
        Ok(Backend { engine, events, pump, thread: Some(thread) })
    }

    pub(crate) fn play(&self) {
        // SAFETY: a free-threaded COM object.
        unsafe {
            if self.engine.IsEnded().as_bool() {
                let _ = self.engine.SetCurrentTime(0.);
            }
            let _ = self.engine.Play();
        }
        self.pump.change(|s| s.playing = true);
    }

    pub(crate) fn pause(&self) {
        // SAFETY: as above.
        let _ = unsafe { self.engine.Pause() };
        self.pump.change(|s| s.playing = false);
    }

    pub(crate) fn seek(&self, to: Duration) {
        // SAFETY: as above.
        let _ = unsafe { self.engine.SetCurrentTime(to.as_secs_f64()) };
        self.pump.change(|s| s.want_until = Some(Instant::now() + WANT_FOR));
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        // SAFETY: as above.
        let _ = unsafe { self.engine.SetMuted(muted) };
    }

    pub(crate) fn set_volume(&self, volume: f32) {
        // SAFETY: as above.
        let _ = unsafe { self.engine.SetVolume(f64::from(volume)) };
    }

    pub(crate) fn duration(&self) -> Option<Duration> {
        // SAFETY: as above. NaN until known, infinite for a live stream.
        seconds(unsafe { self.engine.GetDuration() })
    }

    pub(crate) fn position(&self) -> Duration {
        // SAFETY: as above.
        seconds(unsafe { self.engine.GetCurrentTime() }).unwrap_or_default()
    }

    pub(crate) fn state(&self) -> State {
        if self.events.error.load(Ordering::Relaxed) {
            // SAFETY: as above.
            let code = unsafe { self.engine.GetError() }.map(|e| unsafe { e.GetErrorCode() }).unwrap_or(0);
            return State::Failed(match code {
                2 => "The video couldn’t be downloaded.".into(),
                3 => "The video couldn’t be decoded.".into(),
                4 => "Windows can’t play this kind of video.".into(),
                _ => "The video can’t be played.".into(),
            });
        }
        // SAFETY: as above.
        unsafe {
            let ready = i32::from(self.engine.GetReadyState());
            if !self.events.metadata.load(Ordering::Relaxed) && ready < MF_MEDIA_ENGINE_READY_HAVE_METADATA.0 {
                State::Loading
            } else if self.engine.IsEnded().as_bool() {
                State::Ended
            } else if self.engine.IsPaused().as_bool() {
                State::Paused
            } else if self.engine.IsSeeking().as_bool() || ready < MF_MEDIA_ENGINE_READY_HAVE_FUTURE_DATA.0 {
                State::Buffering
            } else {
                State::Playing
            }
        }
    }

    pub(crate) fn size(&self) -> Option<(u32, u32)> {
        let (mut width, mut height) = (0u32, 0u32);
        // SAFETY: as above.
        unsafe { self.engine.GetNativeVideoSize(Some(&mut width), Some(&mut height)) }.ok()?;
        (width > 0 && height > 0).then_some((width, height))
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.pump.change(|s| s.stop = true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // SAFETY: as above; the engine lets go of its threads and the
        // callback.
        let _ = unsafe { self.engine.Shutdown() };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_addresses_escape_what_urls_cant_carry() {
        assert_eq!(super::file_url(std::path::Path::new(r"C:\Clips\a demo#1.mp4")), "file:///C:/Clips/a%20demo%231.mp4");
    }
}
