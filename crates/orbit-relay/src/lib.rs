//! Orbit's push relay.
//!
//! Push notifications need a server that holds the APNs key or the FCM
//! credentials, and Orbit has no accounts and runs nothing in anyone's
//! cloud. `orbit-relay` is that server, small enough to self-host (one
//! binary, a Dockerfile, a TOML file): see `docs/RELAY.md`.
//!
//! * A host that opted in ("Publish agent activity") sends it sealed
//!   notices for its paired devices; it forwards them to APNs, FCM or a
//!   UnifiedPush endpoint. The payloads are **end-to-end encrypted** with a
//!   key only the host and the device hold ([`seal`]): the relay sees
//!   opaque blobs, a collapse id and the device's push token.
//! * It holds deliveries for a host that is offline: webhooks from forges
//!   and a device's answers from a notification's actions ([`api`]).
//! * It joins a host and a guest into one byte stream for guest links,
//!   which carry their own encryption.
//!
//! The library half ([`seal`], [`payload`], [`api`]) builds without the
//! server: hosts and the mobile app share it. The server is behind the
//! `server` feature.

pub mod api;
pub mod payload;
pub mod render;
pub mod seal;
#[cfg(feature = "server")]
pub mod server;

pub use payload::{Alert, AlertAction, AlertKind, Answer, AnswerReply, Glance, LivePhase, LiveState, Notice};
pub use seal::{Direction, PushKey, SealError};
