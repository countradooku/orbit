//! What restarting Orbit means for the agents, and getting them ready.
//!
//! Installing an update quits the app. Whether that stops running agents
//! depends on where the engine lives: in this process it stops with it; in
//! a host (`orbitd`, local or remote) the agents keep going and the new app
//! reattaches. [`RestartHost`] is that seam. The default asks nothing of the
//! engine and reports how many agents would stop; a persistent host
//! replaces it with [`set_restart_host`] to drain or hand over first.

use std::rc::Rc;

use gpui_kit::*;

use orbit_net::remote::LinkPhase;

use crate::app_state::AppState;
use crate::ui::Attention;

pub trait RestartHost {
    /// Agents that would stop if the app quit now (0 when a host keeps
    /// them running across the restart).
    fn agents_at_risk(&self, cx: &App) -> usize;

    /// Gets the host ready for the app to quit and come back: drain, save,
    /// detach. The update is installed only when this succeeds.
    fn prepare(&self, cx: &mut App) -> Task<Result<(), String>>;
}

struct HostGlobal(Rc<dyn RestartHost>);

impl Global for HostGlobal {}

/// Replaces the restart host (the persistent host daemon does).
pub fn set_restart_host(host: Rc<dyn RestartHost>, cx: &mut App) {
    cx.set_global(HostGlobal(host));
}

/// Installs the default host for this connection.
pub fn init(app: Entity<AppState>, cx: &mut App) {
    if !cx.has_global::<HostGlobal>() {
        set_restart_host(Rc::new(EngineHost { app }), cx);
    }
}

pub fn agents_at_risk(cx: &App) -> usize {
    cx.try_global::<HostGlobal>().map_or(0, |h| h.0.agents_at_risk(cx))
}

/// A host whose `orbitd` an update of this app leaves on its own version:
/// only the app on this computer is replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftBehind {
    pub label: String,
    /// The `orbitd` version running there.
    pub version: String,
}

/// The SSH and WSL hosts this window reached whose `orbitd` is not the
/// version an update to `new` installs here. Hosts not reached yet say
/// nothing about their version and are not listed.
pub fn left_behind<'a>(hosts: impl IntoIterator<Item = (String, Option<&'a LinkPhase>)>, new: &semver::Version) -> Vec<LeftBehind> {
    let new = new.to_string();
    hosts
        .into_iter()
        .filter_map(|(label, phase)| match phase {
            Some(LinkPhase::Ready(info)) if info.version != new => Some(LeftBehind { label, version: info.version.clone() }),
            _ => None,
        })
        .collect()
}

/// [`left_behind`] for the hosts this app knows.
pub fn hosts_left_behind(new: &semver::Version, cx: &App) -> Vec<LeftBehind> {
    let Some(app) = cx.try_global::<crate::settings::SettingsModel>().map(|m| m.app().clone()) else { return Vec::new() };
    let app = app.read(cx);
    let phases: Vec<(String, Option<LinkPhase>)> = app
        .hosts()
        .hosts
        .iter()
        .filter(|h| matches!(h.kind, orbit_net::remote::HostKind::Ssh { .. } | orbit_net::remote::HostKind::Wsl { .. }))
        .map(|h| (h.label(), app.summary(&h.id).phase))
        .collect();
    left_behind(phases.iter().map(|(label, phase)| (label.clone(), phase.as_ref())), new)
}

pub fn prepare(cx: &mut App) -> Task<Result<(), String>> {
    match cx.try_global::<HostGlobal>().map(|h| h.0.clone()) {
        Some(host) => host.prepare(cx),
        None => Task::ready(Ok(())),
    }
}

/// The engine this app talks to today: in this process, or a remote host.
struct EngineHost {
    app: Entity<AppState>,
}

impl RestartHost for EngineHost {
    fn agents_at_risk(&self, cx: &App) -> usize {
        // A remote host outlives this app; only an in-process engine stops.
        if crate::settings::connected_host(cx).0.is_some() {
            return 0;
        }
        let state = self.app.read(cx).state();
        state.threads.values().filter(|t| !t.archived && Attention::of(t) == Attention::Working).count()
    }

    fn prepare(&self, cx: &mut App) -> Task<Result<(), String>> {
        // Unsent settings edits go now; the engine itself shuts down in an
        // orderly way as the app quits (`on_app_quit`).
        crate::settings::flush(cx);
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use orbit_net::remote::{Probe, ProbeInfo};

    use super::{LeftBehind, LinkPhase, left_behind};

    #[test]
    fn hosts_on_another_orbitd_are_left_behind() {
        let ready = |version: &str| LinkPhase::Ready(ProbeInfo { orbitd: 1, version: version.into(), ..Default::default() });
        let (old, same, missing) = (ready("0.4.1"), ready("0.5.0"), LinkPhase::NeedsInstall(Probe::Missing { platform: None }));
        let new = semver::Version::new(0, 5, 0);
        let hosts = [("build box".to_owned(), Some(&old)), ("laptop".to_owned(), Some(&same)), ("new box".to_owned(), Some(&missing)), ("never".to_owned(), None)];
        assert_eq!(left_behind(hosts, &new), vec![LeftBehind { label: "build box".into(), version: "0.4.1".into() }]);
    }
}
