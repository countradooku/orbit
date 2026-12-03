//! Linux (the `gstreamer` feature): GStreamer's `playbin` decodes and plays
//! the sound; its video sink is an `appsink` asking for BGRA, whose
//! streaming thread puts each frame (and the preroll frame, the poster) in
//! the slot.
//!
//! Not compiled on the machine this was written on (no GStreamer there):
//! build it with `--features gstreamer` on Linux with the GStreamer
//! development packages installed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use crate::{Error, Frame, Slot, Source, State};

/// GStreamer started, with a playbin to use.
pub(crate) fn available() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| match gst::init() {
        Ok(()) => gst::ElementFactory::find("playbin").is_some() && gst::ElementFactory::find("appsink").is_some(),
        Err(err) => {
            log::info!("video: GStreamer isn't available ({err}); videos open in a window");
            false
        }
    })
}

fn uri(source: &Source) -> Result<String, Error> {
    match source {
        Source::Url(address) => Ok(address.clone()),
        Source::File(path) => gst::glib::filename_to_uri(path, None).map(|u| u.to_string()).map_err(|_| Error::BadSource(path.display().to_string())),
    }
}

fn frame_from(sample: &gst::Sample) -> Option<Frame> {
    let caps = sample.caps()?;
    let info = gst_video::VideoInfo::from_caps(caps).ok()?;
    let buffer = sample.buffer()?;
    let time = buffer.pts().map(|t| Duration::from_nanos(t.nseconds())).unwrap_or_default();
    let map = buffer.map_readable().ok()?;
    let stride = usize::try_from(*info.stride().first()?).ok()?;
    let offset = *info.offset().first()?;
    Frame::from_rows(info.width(), info.height(), stride, map.as_slice().get(offset..)?, time)
}

/// What the bus said.
#[derive(Default)]
struct Status {
    loaded: bool,
    ended: bool,
    failed: Option<String>,
}

pub(crate) struct Backend {
    playbin: gst::Element,
    status: Mutex<Status>,
    playing: AtomicBool,
    size: Arc<Mutex<Option<(u32, u32)>>>,
}

impl Backend {
    pub(crate) fn open(source: &Source, slot: Arc<Slot>) -> Result<Backend, Error> {
        if !available() {
            return Err(Error::Unsupported);
        }
        let failed = |what: &str| Error::Backend(format!("GStreamer couldn’t {what}."));
        let caps = gst_video::VideoCapsBuilder::new().format(gst_video::VideoFormat::Bgra).build();
        let sink = gst_app::AppSink::builder().caps(&caps).max_buffers(1).drop(true).build();
        let size: Arc<Mutex<Option<(u32, u32)>>> = Arc::default();
        let put = {
            let (slot, size) = (slot.clone(), size.clone());
            move |sample: gst::Sample| {
                if let Some(frame) = frame_from(&sample) {
                    *size.lock().unwrap_or_else(|e| e.into_inner()) = Some((frame.width(), frame.height()));
                    slot.put(frame);
                }
            }
        };
        let preroll = put.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    put(sample);
                    Ok(gst::FlowSuccess::Ok)
                })
                .new_preroll(move |sink| {
                    let sample = sink.pull_preroll().map_err(|_| gst::FlowError::Eos)?;
                    preroll(sample);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let playbin = gst::ElementFactory::make("playbin")
            .property("uri", uri(source)?)
            .property("video-sink", &sink)
            .build()
            .map_err(|_| failed("make a player"))?;
        // Paused prerolls: the header is read and the first frame arrives.
        playbin.set_state(gst::State::Paused).map_err(|_| failed("open the video"))?;
        Ok(Backend { playbin, status: Mutex::default(), playing: AtomicBool::new(false), size })
    }

    /// Reads what the bus has said since the last look.
    fn drain_bus(&self) {
        let Some(bus) = self.playbin.bus() else { return };
        let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(message) = bus.pop() {
            use gst::MessageView;
            match message.view() {
                MessageView::AsyncDone(_) => status.loaded = true,
                MessageView::Eos(_) => {
                    status.ended = true;
                    self.playing.store(false, Ordering::Relaxed);
                }
                MessageView::Error(err) => status.failed = Some(err.error().to_string()),
                _ => {}
            }
        }
    }

    pub(crate) fn play(&self) {
        self.drain_bus();
        let ended = std::mem::take(&mut self.status.lock().unwrap_or_else(|e| e.into_inner()).ended);
        if ended {
            self.seek(Duration::ZERO);
        }
        let _ = self.playbin.set_state(gst::State::Playing);
        self.playing.store(true, Ordering::Relaxed);
    }

    pub(crate) fn pause(&self) {
        let _ = self.playbin.set_state(gst::State::Paused);
        self.playing.store(false, Ordering::Relaxed);
    }

    pub(crate) fn seek(&self, to: Duration) {
        let at = gst::ClockTime::from_nseconds(to.as_nanos() as u64);
        let _ = self.playbin.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, at);
        self.status.lock().unwrap_or_else(|e| e.into_inner()).ended = false;
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        self.playbin.set_property("mute", muted);
    }

    pub(crate) fn set_volume(&self, volume: f32) {
        self.playbin.set_property("volume", f64::from(volume));
    }

    pub(crate) fn duration(&self) -> Option<Duration> {
        self.playbin.query_duration::<gst::ClockTime>().map(|t| Duration::from_nanos(t.nseconds()))
    }

    pub(crate) fn position(&self) -> Duration {
        self.playbin.query_position::<gst::ClockTime>().map(|t| Duration::from_nanos(t.nseconds())).unwrap_or_default()
    }

    pub(crate) fn state(&self) -> State {
        self.drain_bus();
        let status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(why) = &status.failed {
            return State::Failed(why.clone());
        }
        if status.ended {
            return State::Ended;
        }
        if !status.loaded {
            return State::Loading;
        }
        if !self.playing.load(Ordering::Relaxed) {
            return State::Paused;
        }
        let (_, current, _) = self.playbin.state(gst::ClockTime::ZERO);
        if current == gst::State::Playing { State::Playing } else { State::Buffering }
    }

    pub(crate) fn size(&self) -> Option<(u32, u32)> {
        *self.size.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
    }
}
