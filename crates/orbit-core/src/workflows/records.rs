//! Workflow runs as the store keeps them: rebuilt from the meta log,
//! written back when it is compacted.

use std::collections::HashMap;

use orbit_proto::*;

/// Finished runs kept, across compaction.
pub const KEEP_FINISHED: usize = 500;
/// Finished runs in a client snapshot (open runs are always there).
pub const SNAPSHOT_FINISHED: usize = 100;

#[derive(Default)]
pub struct Runs {
    runs: HashMap<WorkflowRunId, WorkflowRun>,
}

impl Runs {
    pub fn get(&self, id: WorkflowRunId) -> Option<&WorkflowRun> {
        self.runs.get(&id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &WorkflowRun> {
        self.runs.values()
    }

    pub fn len(&self) -> usize {
        self.runs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// Runs newest first.
    pub fn newest(&self) -> Vec<&WorkflowRun> {
        let mut list: Vec<&WorkflowRun> = self.runs.values().collect();
        list.sort_by_key(|r| std::cmp::Reverse(r.id));
        list
    }

    pub fn apply(&mut self, event: Event) {
        if let Event::WorkflowRun(run) = event {
            observe_raw_id(run.id.0);
            self.runs.insert(run.id, *run);
            let finished = self.runs.values().filter(|r| !r.status.is_open()).count();
            if finished > KEEP_FINISHED {
                let mut old: Vec<WorkflowRunId> = self.runs.values().filter(|r| !r.status.is_open()).map(|r| r.id).collect();
                old.sort();
                for id in old.into_iter().take(finished - KEEP_FINISHED) {
                    self.runs.remove(&id);
                }
            }
        }
    }

    pub fn records(&self, seq: u64) -> Vec<Envelope> {
        let mut runs: Vec<&WorkflowRun> = self.runs.values().collect();
        runs.sort_by_key(|r| r.id);
        runs.into_iter().map(|r| Envelope { seq, event: Event::WorkflowRun(Box::new(r.clone())) }).collect()
    }

    /// Open runs and the newest finished ones, newest first.
    pub fn snapshot(&self) -> Vec<WorkflowRun> {
        let mut finished = 0;
        self.newest()
            .into_iter()
            .filter(|r| {
                if r.status.is_open() {
                    return true;
                }
                finished += 1;
                finished <= SNAPSHOT_FINISHED
            })
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_runs_are_capped_and_open_ones_kept() {
        let mut runs = Runs::default();
        let open = WorkflowRun { id: WorkflowRunId(1), ..Default::default() };
        runs.apply(Event::WorkflowRun(Box::new(open)));
        for i in 0..(KEEP_FINISHED as u64 + 5) {
            let r = WorkflowRun { id: WorkflowRunId(10 + i), status: WorkflowStatus::Succeeded, ..Default::default() };
            runs.apply(Event::WorkflowRun(Box::new(r)));
        }
        assert_eq!(runs.len(), KEEP_FINISHED + 1);
        assert!(runs.get(WorkflowRunId(1)).is_some(), "open runs stay");
        assert!(runs.get(WorkflowRunId(10)).is_none(), "the oldest finished go");
        assert_eq!(runs.snapshot().len(), SNAPSHOT_FINISHED + 1);
        assert_eq!(runs.records(7).len(), runs.len());
    }
}
