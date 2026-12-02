//! This computer's load, for load balancing between hosts
//! (`HostCommand::Resources`, chosen from in `orbit_net::balance`).
//!
//! CPU use needs two samples. The first request starts a sampler thread
//! that refreshes every [`EVERY`] for [`LINGER`] after the last request, then
//! stops: no cost while nobody balances. Until its second sample the CPU
//! figure is `None`.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use orbit_proto::HostResources;

/// How often the sampler refreshes.
pub const EVERY: Duration = Duration::from_secs(2);
/// How long it keeps sampling after the last request.
pub const LINGER: Duration = Duration::from_secs(120);

struct Sampler {
    latest: HostResources,
    asked: Instant,
    running: bool,
}

fn sampler() -> &'static Mutex<Sampler> {
    static SAMPLER: std::sync::OnceLock<Mutex<Sampler>> = std::sync::OnceLock::new();
    SAMPLER.get_or_init(|| Mutex::new(Sampler { latest: HostResources::default(), asked: Instant::now(), running: false }))
}

fn read(system: &mut sysinfo::System, with_cpu: bool) -> HostResources {
    system.refresh_memory();
    system.refresh_cpu_usage();
    let cpus = system.cpus();
    let cpu_busy_permille = (with_cpu && !cpus.is_empty())
        .then(|| (cpus.iter().map(|c| c.cpu_usage() as f64).sum::<f64>() / cpus.len() as f64 * 10.0).round().clamp(0.0, 1000.0) as u32);
    HostResources {
        cpu_count: cpus.len().max(1) as u32,
        cpu_busy_permille,
        memory_total: system.total_memory(),
        memory_available: system.available_memory(),
        working: 0,
    }
}

/// The latest sample (starting the sampler when it isn't running).
pub fn sample() -> HostResources {
    let mut guard = sampler().lock().unwrap_or_else(|e| e.into_inner());
    guard.asked = Instant::now();
    if !guard.running {
        guard.running = true;
        let mut system = sysinfo::System::new();
        guard.latest = read(&mut system, false);
        let spawned = std::thread::Builder::new().name("orbit-resources".into()).spawn(move || {
            loop {
                std::thread::sleep(EVERY);
                let fresh = read(&mut system, true);
                let mut guard = sampler().lock().unwrap_or_else(|e| e.into_inner());
                guard.latest = fresh;
                if guard.asked.elapsed() > LINGER {
                    guard.running = false;
                    return;
                }
            }
        });
        if spawned.is_err() {
            guard.running = false;
        }
    }
    guard.latest
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_sample_names_cpus_and_memory_then_cpu_use() {
        let first = super::sample();
        assert!(first.cpu_count >= 1);
        assert!(first.memory_total > 0 && first.memory_available <= first.memory_total, "{first:?}");
        std::thread::sleep(super::EVERY + std::time::Duration::from_millis(500));
        let later = super::sample();
        assert!(later.cpu_busy_permille.is_some_and(|p| p <= 1000), "{later:?}");
    }
}
