//! The number of threads that need you, on Orbit's dock or taskbar icon,
//! while the window is in the background (the workspace clears it when the
//! window comes to the front).
//!
//! * **Linux:** the `com.canonical.Unity.LauncherEntry` D-Bus signal, which
//!   KDE Plasma's task manager, Ubuntu's dock, Dash to Dock and Plank show.
//!   It names the desktop entry `dev.orbit.Orbit.desktop` (the window's
//!   app_id). The signal is sent from a connection that stays open, since
//!   docks drop a badge whose sender has left the bus.
//! * **macOS and Windows:** not yet. GPUI has no badge call, and the dock
//!   tile (`NSDockTile`) and the taskbar overlay (`ITaskbarList3`) need
//!   platform code this module does not have.

/// Shows `count` on the icon; 0 hides the badge. Cheap to call often: only
/// a change is sent.
pub fn show(count: usize) {
    imp::show(count);
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::mpsc::{Sender, channel};

    const APP_URI: &str = "application://dev.orbit.Orbit.desktop";
    const PATH: &str = "/dev/orbit/Orbit/LauncherEntry";

    struct Badge {
        last: Option<usize>,
        tx: Option<Sender<usize>>,
    }

    static BADGE: Mutex<Badge> = Mutex::new(Badge { last: None, tx: None });

    pub fn show(count: usize) {
        let Ok(mut badge) = BADGE.lock() else { return };
        // Nothing shown yet and nothing to show: don't open a connection.
        if badge.last == Some(count) || (badge.last.is_none() && count == 0) {
            return;
        }
        badge.last = Some(count);
        if badge.tx.is_none() {
            let (tx, rx) = channel::<usize>();
            let spawned = std::thread::Builder::new().name("orbit-badge".into()).spawn(move || {
                let connection = match zbus::blocking::Connection::session() {
                    Ok(connection) => connection,
                    Err(err) => {
                        log::debug!("no dock badge: {err}");
                        return;
                    }
                };
                // The connection lives as long as this thread.
                while let Ok(count) = rx.recv() {
                    let mut properties: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
                    properties.insert("count", zbus::zvariant::Value::from(count as i64));
                    properties.insert("count-visible", zbus::zvariant::Value::from(count > 0));
                    let body = (APP_URI, properties);
                    if let Err(err) = connection.emit_signal(None::<&str>, PATH, "com.canonical.Unity.LauncherEntry", "Update", &body) {
                        log::debug!("couldn't update the dock badge: {err}");
                    }
                }
            });
            if spawned.is_err() {
                return;
            }
            badge.tx = Some(tx);
        }
        if let Some(tx) = &badge.tx {
            let _ = tx.send(count);
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    pub fn show(_: usize) {}
}
