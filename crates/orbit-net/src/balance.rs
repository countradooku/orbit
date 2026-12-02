//! Load balancing: which connected computer a new thread should run on.
//!
//! Each host reports its load (`HostCommand::Resources`). The score is the
//! user's weight for the host (Prefer, Normal, Less often; Manual only is
//! never picked) × its CPUs × the share of them idle × the share of memory
//! free, lowered for each turn already running there. A host whose CPUs are
//! over 95 % busy, with under 5 % of its memory free, or that hasn't
//! answered, is skipped. Nothing eligible: no choice, and the thread stays
//! where the window is.

use orbit_proto::HostResources;

/// How much the user wants a host used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Prefer,
    Normal,
    LessOften,
    ManualOnly,
}

impl Weight {
    pub const ALL: [Weight; 4] = [Weight::Prefer, Weight::Normal, Weight::LessOften, Weight::ManualOnly];

    /// As kept in `hosts.json`.
    pub fn key(self) -> &'static str {
        match self {
            Weight::Prefer => "prefer",
            Weight::Normal => "normal",
            Weight::LessOften => "less",
            Weight::ManualOnly => "manual",
        }
    }

    /// Unknown or empty: normal.
    pub fn from_key(key: &str) -> Self {
        Self::ALL.into_iter().find(|w| w.key() == key).unwrap_or(Weight::Normal)
    }

    pub fn label(self) -> &'static str {
        match self {
            Weight::Prefer => "Prefer",
            Weight::Normal => "Normal",
            Weight::LessOften => "Less often",
            Weight::ManualOnly => "Manual only",
        }
    }

    fn factor(self) -> f64 {
        match self {
            Weight::Prefer => 1.0,
            Weight::Normal => 0.5,
            Weight::LessOften => 0.25,
            Weight::ManualOnly => 0.0,
        }
    }
}

/// One host to weigh: its id, its load (`None`: it didn't answer), and the
/// user's weight.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: String,
    pub resources: Option<HostResources>,
    pub weight: Weight,
}

/// How attractive a host is now; `None` when it can't be picked.
pub fn score(candidate: &Candidate) -> Option<f64> {
    let r = candidate.resources?;
    let weight = candidate.weight.factor();
    if weight <= 0.0 || r.cpu_count == 0 || r.memory_total == 0 {
        return None;
    }
    // Before the host's second CPU sample, assume it half busy.
    let busy = r.cpu_busy_permille.unwrap_or(500).min(1000) as f64 / 1000.0;
    if busy >= 0.95 {
        return None;
    }
    let memory = r.memory_available as f64 / r.memory_total as f64;
    if memory <= 0.05 {
        return None;
    }
    Some(weight * r.cpu_count as f64 * (1.0 - busy) * memory / (1.0 + r.working as f64))
}

/// The best host, or `None` when none can be picked. Ties go to the first.
pub fn choose(candidates: &[Candidate]) -> Option<String> {
    let mut best: Option<(&str, f64)> = None;
    for candidate in candidates {
        if let Some(s) = score(candidate)
            && best.is_none_or(|(_, b)| s > b)
        {
            best = Some((&candidate.id, s));
        }
    }
    best.map(|(id, _)| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(id: &str, cpus: u32, busy: Option<u32>, free: u64, working: u32, weight: Weight) -> Candidate {
        Candidate {
            id: id.into(),
            resources: Some(HostResources { cpu_count: cpus, cpu_busy_permille: busy, memory_total: 100, memory_available: free, working }),
            weight,
        }
    }

    #[test]
    fn the_idle_big_machine_wins() {
        let hosts = [host("laptop", 8, Some(600), 30, 0, Weight::Normal), host("studio", 24, Some(100), 70, 0, Weight::Normal)];
        assert_eq!(choose(&hosts).as_deref(), Some("studio"));
    }

    #[test]
    fn weights_running_turns_and_limits_count() {
        // Preferred laptop beats an equal normal one.
        let hosts = [host("a", 8, Some(200), 50, 0, Weight::Normal), host("b", 8, Some(200), 50, 0, Weight::Prefer)];
        assert_eq!(choose(&hosts).as_deref(), Some("b"));
        // Busy with three turns: the other one.
        let hosts = [host("a", 8, Some(200), 50, 3, Weight::Normal), host("b", 8, Some(200), 50, 0, Weight::Normal)];
        assert_eq!(choose(&hosts).as_deref(), Some("b"));
        // Manual only, saturated CPU, no memory, no answer: never.
        let silent = Candidate { id: "silent".into(), resources: None, weight: Weight::Prefer };
        let hosts = [
            host("manual", 64, Some(0), 90, 0, Weight::ManualOnly),
            host("hot", 64, Some(960), 90, 0, Weight::Prefer),
            host("full", 64, Some(0), 4, 0, Weight::Prefer),
            silent,
        ];
        assert_eq!(choose(&hosts), None);
        // A first sample (no CPU figure yet) still counts.
        assert!(score(&host("new", 4, None, 50, 0, Weight::Normal)).is_some());
    }

    #[test]
    fn weights_round_trip_and_default_to_normal() {
        for w in Weight::ALL {
            assert_eq!(Weight::from_key(w.key()), w);
        }
        assert_eq!(Weight::from_key(""), Weight::Normal);
        assert_eq!(Weight::from_key("bogus"), Weight::Normal);
    }
}
