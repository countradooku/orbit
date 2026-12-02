//! What a workflow run records beyond its steps, read from its step
//! records' JSON (see [`crate::workflow`]): its tags and subjects, a
//! question's kind, rich choices and links, who answered and when, and
//! whether it waits for room in a pool. Shared by the engine and every
//! client, so they read runs the same way.

use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};

use crate::workflow::{StepRecord, StepStatus, WorkflowRun, WorkflowStatus};

/// One answer an `ask` step offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub description: String,
    /// The answer needs a reason with it.
    pub require_reason: bool,
}

/// A link shown with a question (`{{…}}` templates allowed).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub label: String,
    pub url: String,
}

// ── What a run records beyond its steps ─────────────────────────────────
//
// A run's tags and subjects, a question's kind, rich choices and links, and
// who answered it travel inside the run's step records as JSON, so the
// logged layout stays as it is: the tags and subjects in a leading record
// called [`RUN_RECORD`] (ids starting with `@` are reserved, as in T3), the
// question's details in its step's output while it waits, the answer's
// author and time in the output once answered.

/// The reserved step record holding a run's tags and subjects.
pub const RUN_RECORD: &str = "@run";
/// How a queued step's error starts.
pub const QUEUED: &str = "Queued";

/// A run's tags and subjects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunInfo {
    pub tags: Vec<String>,
    /// What the run is about (`subject`), then what it touched (forge steps
    /// that commented on or created an issue or pull request).
    pub subjects: Vec<Subject>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subject {
    /// An issue or pull request address, `#12`, or `thread:<id>`.
    pub reference: String,
    /// The run is about it (else it only touched it).
    pub primary: bool,
}

fn json_strings(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

fn json_text(value: Option<&Value>, key: &str) -> String {
    value.and_then(|v| v.get(key)).and_then(|v| v.as_str()).unwrap_or_default().to_owned()
}

impl RunInfo {
    pub fn of(run: &WorkflowRun) -> RunInfo {
        let Some(record) = run.step(RUN_RECORD) else { return RunInfo::default() };
        let Ok(value) = sonic_rs::from_str::<Value>(&record.output) else { return RunInfo::default() };
        let mut subjects: Vec<Subject> =
            json_strings(&value, "subjects").into_iter().map(|reference| Subject { reference, primary: true }).collect();
        subjects.extend(json_strings(&value, "touched").into_iter().map(|reference| Subject { reference, primary: false }));
        RunInfo { tags: json_strings(&value, "tags"), subjects }
    }

    /// The record's output.
    pub fn to_output(&self) -> String {
        let list = |primary: bool| -> Vec<Value> {
            self.subjects.iter().filter(|s| s.primary == primary).map(|s| Value::from(s.reference.as_str())).collect()
        };
        let tags: Vec<Value> = self.tags.iter().map(|t| Value::from(t.as_str())).collect();
        let mut o = sonic_rs::Object::new();
        o.insert("tags", Value::from(tags));
        o.insert("subjects", Value::from(list(true)));
        o.insert("touched", Value::from(list(false)));
        sonic_rs::to_string(&o).unwrap_or_default()
    }

    /// Adds a subject unless it is there already.
    pub fn add(&mut self, reference: &str, primary: bool) {
        let reference = reference.trim();
        if reference.is_empty() {
            return;
        }
        if let Some(found) = self.subjects.iter_mut().find(|s| same_subject(&s.reference, reference)) {
            found.primary |= primary;
            return;
        }
        self.subjects.push(Subject { reference: reference.to_owned(), primary });
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t.eq_ignore_ascii_case(tag.trim()))
    }

    /// Whether the run is about or touched `reference`.
    pub fn concerns(&self, reference: &str) -> bool {
        self.subjects.iter().any(|s| same_subject(&s.reference, reference))
    }
}

/// Whether two subject references name the same item: equal, or one is an
/// address ending in the other's number (`…/pull/12` and `#12`).
pub fn same_subject(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().trim_end_matches('/'), b.trim().trim_end_matches('/'));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let number = |s: &str| -> Option<String> {
        let s = s.trim_start_matches(['#', '!']);
        (!s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())).then(|| s.to_owned())
    };
    let ends = |url: &str, n: &str| url.contains("://") && url.rsplit('/').next() == Some(n);
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x == y,
        (Some(n), None) => ends(b, &n),
        (None, Some(n)) => ends(a, &n),
        (None, None) => false,
    }
}

/// A waiting question's details: its kind, choices and links.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestionInfo {
    pub kind: String,
    pub kind_label: String,
    pub choices: Vec<Choice>,
    pub links: Vec<Link>,
}

impl QuestionInfo {
    /// The details of the question `run` waits on, if any.
    pub fn of(run: &WorkflowRun) -> Option<QuestionInfo> {
        let WorkflowStatus::Waiting(q) = &run.status else { return None };
        let record = run.step(&q.step)?;
        let value = sonic_rs::from_str::<Value>(&record.output).ok();
        let question = value.as_ref().and_then(|v| v.get("question"));
        let mut choices: Vec<Choice> = question
            .and_then(|q| q.get("choices"))
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .map(|c| Choice {
                        value: json_text(Some(c), "value"),
                        description: json_text(Some(c), "description"),
                        require_reason: c.get("require_reason").and_then(|v| v.as_bool()).unwrap_or(false),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if choices.is_empty() {
            choices = q.choices.iter().map(|c| Choice { value: c.clone(), ..Default::default() }).collect();
        }
        let links = question
            .and_then(|q| q.get("links"))
            .and_then(|c| c.as_array())
            .map(|a| a.iter().map(|l| Link { label: json_text(Some(l), "label"), url: json_text(Some(l), "url") }).collect())
            .unwrap_or_default();
        Some(QuestionInfo { kind: json_text(question, "kind"), kind_label: json_text(question, "kind_label"), choices, links })
    }

    /// The waiting step's output carrying these details.
    pub fn to_output(&self) -> String {
        let mut choices = Vec::new();
        for c in &self.choices {
            let mut o = sonic_rs::Object::new();
            o.insert("value", c.value.as_str());
            o.insert("description", c.description.as_str());
            o.insert("require_reason", c.require_reason);
            choices.push(Value::from(o));
        }
        let mut links = Vec::new();
        for l in &self.links {
            let mut o = sonic_rs::Object::new();
            o.insert("label", l.label.as_str());
            o.insert("url", l.url.as_str());
            links.push(Value::from(o));
        }
        let mut q = sonic_rs::Object::new();
        q.insert("kind", self.kind.as_str());
        q.insert("kind_label", self.kind_label.as_str());
        q.insert("choices", Value::from(choices));
        q.insert("links", Value::from(links));
        let mut root = sonic_rs::Object::new();
        root.insert("question", Value::from(q));
        sonic_rs::to_string(&root).unwrap_or_default()
    }
}

/// Who answered a question and when, from its step's output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answered {
    pub answer: String,
    pub reason: String,
    pub by: String,
    pub at_ms: u64,
    pub withdrawn: bool,
}

impl Answered {
    pub fn of(record: &StepRecord) -> Option<Answered> {
        let value = sonic_rs::from_str::<Value>(&record.output).ok()?;
        let answer = value.get("answer")?.as_str()?.to_owned();
        Some(Answered {
            answer,
            reason: json_text(Some(&value), "reason"),
            by: json_text(Some(&value), "answered_by"),
            at_ms: value.get("answered_at").and_then(|v| v.as_u64()).unwrap_or(0),
            withdrawn: value.get("withdrawn").and_then(|v| v.as_bool()).unwrap_or(false),
        })
    }
}

/// Whether a step waits for room in a pool.
pub fn is_queued(record: &StepRecord) -> bool {
    record.status == StepStatus::Waiting
        && record.retry_ms == 0
        && record.thread.is_none()
        && record.child.is_none()
        && record.error.starts_with(QUEUED)
}

/// The record of the step a run is at (the first one not done or
/// skipped), with its index.
pub fn current_step(run: &WorkflowRun) -> Option<(usize, &StepRecord)> {
    run.steps
        .iter()
        .enumerate()
        .find(|(_, s)| !is_reserved(&s.id) && !matches!(s.status, StepStatus::Done | StepStatus::Skipped))
}

/// Whether a run waits for room in a pool (its next step is queued).
pub fn run_queued(run: &WorkflowRun) -> bool {
    run.status == WorkflowStatus::Running && current_step(run).is_some_and(|(_, s)| is_queued(s))
}

/// Whether a step record is one of the run's reserved records, not a step.
pub fn is_reserved(id: &str) -> bool {
    id.starts_with('@')
}

