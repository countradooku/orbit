//! Orbit's client core for the native apps (`apps/ios`, `apps/android`).
//!
//! The apps are remote-only: they pair with a host's `orbitd` and show its
//! threads. Only this crate speaks the protocol (the wire format is
//! `wincode`, see `orbit-proto`), so Swift and Kotlin never drift from the
//! desktop. It is exposed through BoltFFI as a coarse, UI-shaped API:
//! [`OrbitCore`] with command methods, and a few records delivered as diffs
//! on BoltFFI streams (an `AsyncStream` in Swift, a `Flow` in Kotlin). See
//! `docs/MOBILE.md`.
//!
//! It builds on `orbit-net` without its `engine` feature: no engine and no
//! GPUI are linked into the apps.

pub mod cache;
pub mod core;
mod events;
pub mod hosts;
pub mod markdown;
pub mod model;
pub mod requests;

pub use crate::core::{
    InboxUpdate, Notice, OrbitCore, PairLink, ThreadAction, new_cache_key, normalize_address, parse_pair_link,
};
pub use crate::hosts::{ConnectionProblem, HostRoute, HostSummary, host_route};
pub use crate::markdown::*;
pub use crate::model::*;
pub use crate::requests::*;

boltffi::scaffolding!();
