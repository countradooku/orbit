//! No video backend in this build (Linux without the `gstreamer` feature,
//! or another system): [`crate::available`] is false and opening fails, so
//! the app shows videos another way.

use std::sync::Arc;
use std::time::Duration;

use crate::{Error, Slot, Source, State};

pub(crate) fn available() -> bool {
    false
}

pub(crate) struct Backend;

impl Backend {
    pub(crate) fn open(_: &Source, _: Arc<Slot>) -> Result<Backend, Error> {
        Err(Error::Unsupported)
    }

    pub(crate) fn play(&self) {}

    pub(crate) fn pause(&self) {}

    pub(crate) fn seek(&self, _: Duration) {}

    pub(crate) fn set_muted(&self, _: bool) {}

    pub(crate) fn set_volume(&self, _: f32) {}

    pub(crate) fn duration(&self) -> Option<Duration> {
        None
    }

    pub(crate) fn position(&self) -> Duration {
        Duration::ZERO
    }

    pub(crate) fn state(&self) -> State {
        State::Failed(Error::Unsupported.to_string())
    }

    pub(crate) fn size(&self) -> Option<(u32, u32)> {
        None
    }
}
