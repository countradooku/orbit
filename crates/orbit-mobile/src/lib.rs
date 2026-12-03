//! Orbit's client core for the mobile app (`apps/mobile`, a Native Shell
//! app written in Rust that depends on this crate directly).
//!
//! The app is remote-only: it pairs with a host's `orbitd` and shows its
//! threads. Only this crate speaks the protocol (the wire format is
//! `wincode`, see `orbit-proto`), so the app never drifts from the desktop.
//! The API is coarse and UI-shaped: [`OrbitCore`] with command methods, and
//! a few records delivered as diffs on [`Subscription`] streams the app
//! reads on its own executor. See `docs/MOBILE.md`.
//!
//! It builds on `orbit-net` without its `engine` feature: no engine and no
//! GPUI are linked into the app.

pub mod cache;
pub mod code;
pub mod composer;
pub mod core;
pub mod devices;
pub mod events;
pub mod files;
pub mod forge;
pub mod hosts;
pub mod markdown;
pub mod model;
pub mod requests;
pub mod review;
pub mod terminal;
pub mod usage;
pub mod voice;
pub mod workflows;
pub mod outbox;
pub mod preview;
pub mod diagnostics;

pub use crate::core::{
    InboxUpdate, Notice, OrbitCore, PairLink, ThreadAction, new_cache_key, normalize_address, parse_pair_link,
};
pub use crate::code::CodeUpdate;
pub use crate::composer::*;
pub use crate::devices::*;
pub use crate::events::Subscription;
pub use crate::files::*;
pub use crate::forge::*;
pub use crate::hosts::{ConnectionProblem, HostRoute, HostSummary, host_route};
pub use crate::model::*;
pub use crate::requests::*;
pub use crate::review::*;
pub use crate::terminal::*;
pub use crate::usage::*;
pub use crate::voice::*;
pub use crate::workflows::*;
pub use crate::preview::{PreviewPage, PreviewPort, address_on_computer, preview_address};
pub use crate::outbox::{OutboxUpdate, QueuedChange};
pub use crate::diagnostics::{AppFacts, CrashReport, crash_reports, delete_crash_reports, install_crash_reporter};
