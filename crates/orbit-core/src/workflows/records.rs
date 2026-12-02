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
    /// Stopped top-level runs kept per workflow, when its file says.
    skipped_kept: HashMap<String, usize>,
}

/// A run a `stop` step ended at the top level: T3's "skipped" runs, kept
/// apart so a workflow that mostly finds nothing to do doesn't push the
/// others out.
fn skipped(run: &WorkflowRun) -> bool {
    run.parent.is_none() && matches!(run.status, WorkflowStatus::Stopped(_))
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

    pub fn set_skipped_kept(&mut self, kept: HashMap<String, usize>) {
        self.skipped_kept = kept;
        let names: Vec<String> = self.runs.values().filter(|r| skipped(r)).map(|r| r.workflow.clone()).collect();
        for name in names {
            self.prune_skipped(&name);
        }
    }

    fn prune_skipped(&mut self, workflow: &str) {
        let keep = self.skipped_kept.get(workflow).copied().unwrap_or(crate::workflows::DEFAULT_SKIPPED_KEPT as usize);
        let mut old: Vec<WorkflowRunId> = self.runs.values().filter(|r| r.workflow == workflow && skipped(r)).map(|r| r.id).collect();
        if old.len() > keep {
            old.sort();
            let extra = old.len() - keep;
            for id in old.into_iter().take(extra) {
                self.runs.remove(&id);
            }
        }
    }

    pub fn apply(&mut self, event: Event) {
        if let Event::WorkflowRun(run) = event {
            observe_raw_id(run.id.0);
            let workflow = run.workflow.clone();
            let was_skipped = skipped(&run);
            self.runs.insert(run.id, *run);
            if was_skipped {
                return self.prune_skipped(&workflow);
            }
            let finished = self.runs.values().filter(|r| !r.status.is_open() && !skipped(r)).count();
            if finished > KEEP_FINISHED {
                let mut old: Vec<WorkflowRunId> = self.runs.values().filter(|r| !r.status.is_open() && !skipped(r)).map(|r| r.id).collect();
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

    /// Open runs and the newest finished ones, newest first; stopped runs
    /// are counted apart, so they can't push the rest out.
    pub fn snapshot(&self) -> Vec<WorkflowRun> {
        let (mut finished, mut stopped) = (0, 0);
        self.newest()
            .into_iter()
            .filter(|r| {
                if r.status.is_open() {
                    return true;
                }
                let count = if skipped(r) { &mut stopped } else { &mut finished };
                *count += 1;
                *count <= SNAPSHOT_FINISHED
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

    #[test]
    fn stopped_runs_are_kept_apart_per_workflow() {
        let mut runs = Runs::default();
        let mut kept = HashMap::new();
        kept.insert("triage".to_owned(), 3);
        runs.set_skipped_kept(kept);
        let done = WorkflowRun { id: WorkflowRunId(1), workflow: "triage".into(), status: WorkflowStatus::Succeeded, ..Default::default() };
        runs.apply(Event::WorkflowRun(Box::new(done)));
        for i in 0..10 {
            let r = WorkflowRun {
                id: WorkflowRunId(10 + i),
                workflow: "triage".into(),
                status: WorkflowStatus::Stopped("Nothing new.".into()),
                ..Default::default()
            };
            runs.apply(Event::WorkflowRun(Box::new(r)));
        }
        // Three stopped runs kept, the newest; the finished run untouched.
        assert_eq!(runs.len(), 4);
        assert!(runs.get(WorkflowRunId(1)).is_some());
        assert!(runs.get(WorkflowRunId(19)).is_some() && runs.get(WorkflowRunId(16)).is_none());
        // A child run that stopped counts as finished, not skipped.
        let child = WorkflowRun {
            id: WorkflowRunId(50),
            workflow: "triage".into(),
            parent: Some(WorkflowRunId(1)),
            status: WorkflowStatus::Stopped("x".into()),
            ..Default::default()
        };
        runs.apply(Event::WorkflowRun(Box::new(child)));
        assert_eq!(runs.len(), 5);
    }
}
