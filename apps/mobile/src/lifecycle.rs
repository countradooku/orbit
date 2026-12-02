//! Battery: the connection lives only while the app is in use.
//!
//! In the background the app holds no connection and runs no timers: the
//! core writes its cache and closes the socket ([`orbit_mobile::OrbitCore::suspend`]),
//! and push notifications (M5) say what happened meanwhile. Back in the
//! foreground it reconnects at once ([`orbit_mobile::OrbitCore::resume`]).
//! When the network comes back while the app is open, it tries at once
//! instead of waiting out the back-off. Changes made meanwhile wait in the
//! offline queue and go out on the next connection.
//!
//! Also the facts the crash reports and diagnostics carry about the app.

use nsh_core::platform::{Idiom, Lifecycle, Os};
use nsh_core::prelude::*;
use orbit_mobile::{AppFacts, ConnectionPhase};

use crate::store::Store;

/// What the core should do as the app's state changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// Close the connection: nothing runs in the background.
    Suspend,
    /// Connect again now.
    Resume,
    Nothing,
}

/// The step for going from `before` to `now`. Inactive (the app switcher,
/// a call, Control Center over the app) keeps the connection: it is still
/// on screen and often comes straight back.
pub fn wake(before: Lifecycle, now: Lifecycle) -> Wake {
    match (before, now) {
        (Lifecycle::Background, Lifecycle::Background) => Wake::Nothing,
        (_, Lifecycle::Background) => Wake::Suspend,
        (Lifecycle::Background, _) => Wake::Resume,
        _ => Wake::Nothing,
    }
}

/// Follows the app's lifecycle and the network for the store's core. Call
/// once, from the root.
pub fn follow(store: Store) {
    let last = stored(Lifecycle::Active);
    effect(move || {
        let now = lifecycle();
        let before = last.get();
        last.replace(now);
        let Some(core) = store.core() else { return };
        match wake(before, now) {
            Wake::Suspend => core.suspend(),
            Wake::Resume => core.resume(),
            Wake::Nothing => {}
        }
    });
    let was_online = stored(true);
    effect(move || {
        let online = network().online();
        let came_back = online && !was_online.get();
        was_online.replace(online);
        if came_back
            && last.get() != Lifecycle::Background
            && let Some(core) = store.core()
            && core.connection().phase != ConnectionPhase::Connected
        {
            core.reconnect_now();
        }
    });
}

/// This app and device, for crash reports and diagnostics.
pub fn app_facts() -> AppFacts {
    let info = app_info();
    let version = info.as_ref().and_then(|i| i.version.clone()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    let build = info.as_ref().and_then(|i| i.build).map(|b| format!(" ({b})")).unwrap_or_default();
    let (major, minor) = os_version();
    let system = match os() {
        Os::Ios => format!("iOS {major}.{minor}"),
        Os::Android => format!("Android (API {major})"),
        other => format!("{other:?}"),
    };
    let device = match (os(), idiom()) {
        (Os::Ios, Idiom::Pad) => "iPad",
        (Os::Ios, _) => "iPhone",
        (Os::Android, Idiom::Pad) => "Android tablet",
        (Os::Android, _) => "Android phone",
        _ => "Computer",
    };
    AppFacts { version: format!("{version}{build}"), system, device: device.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_background_closes_the_connection() {
        assert_eq!(wake(Lifecycle::Active, Lifecycle::Inactive), Wake::Nothing);
        assert_eq!(wake(Lifecycle::Inactive, Lifecycle::Background), Wake::Suspend);
        assert_eq!(wake(Lifecycle::Active, Lifecycle::Background), Wake::Suspend);
        assert_eq!(wake(Lifecycle::Background, Lifecycle::Background), Wake::Nothing);
        assert_eq!(wake(Lifecycle::Background, Lifecycle::Inactive), Wake::Resume);
        assert_eq!(wake(Lifecycle::Background, Lifecycle::Active), Wake::Resume);
        assert_eq!(wake(Lifecycle::Inactive, Lifecycle::Active), Wake::Nothing);
    }
}
