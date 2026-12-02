//! Telemetry export the user sets up: traces, metrics and logs sent to an
//! OpenTelemetry (OTLP/HTTP) receiver of their own. Nothing is sent unless
//! an endpoint is set; Orbit has no telemetry of its own.
//!
//! The settings live in the engine's own file (`telemetry.json`), not in
//! the logged [`crate::Settings`]. None of these types are logged.

use bitcode::{Decode, Encode};

/// Where each signal goes; an empty URL sends nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TelemetrySettings {
    /// `http://localhost:4318/v1/traces`: one span per finished turn.
    pub traces_url: String,
    /// `http://localhost:4318/v1/metrics`: turns, tokens and cost.
    pub metrics_url: String,
    /// `http://localhost:4318/v1/logs`: failed turns and the engine's
    /// warnings.
    pub logs_url: String,
}

impl TelemetrySettings {
    pub fn trimmed(mut self) -> Self {
        for url in [&mut self.traces_url, &mut self.metrics_url, &mut self.logs_url] {
            *url = url.trim().to_owned();
        }
        self
    }

    pub fn enabled(&self) -> bool {
        !(self.traces_url.is_empty() && self.metrics_url.is_empty() && self.logs_url.is_empty())
    }
}

/// What [`crate::Command::Telemetry`] asks.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TelemetryCommand {
    /// Replies [`TelemetryReply::Settings`].
    Get,
    /// Replace the settings (each URL must be `http(s)://`; plain HTTP only
    /// to this computer). Replies [`TelemetryReply::Settings`].
    Set(TelemetrySettings),
    /// Send an empty export to `url` and say how the receiver answered.
    /// Replies [`TelemetryReply::Check`].
    Test { url: String },
    /// What went wrong and what was slow lately: the engine's recent spans
    /// (one per finished turn) and warnings, kept in memory whether or not
    /// anything is exported. `since_ms` (Unix ms; 0 for everything kept)
    /// and `limit` (rows per list). Replies [`TelemetryReply::Summary`].
    Summary { since_ms: u64, limit: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TelemetryReply {
    Settings(TelemetrySettings),
    Check(EndpointCheck),
    Summary(Box<TraceSummary>),
}

/// One span: a finished turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TraceSpan {
    /// `turn claude` or `turn codex`, the agent's runtime.
    pub name: String,
    pub thread: crate::ids::ThreadId,
    pub turn: u32,
    pub model: String,
    pub started_ms: u64,
    pub duration_ms: u64,
    /// Why it didn't complete.
    pub error: Option<String>,
    /// The warnings and errors logged during it (filled in summaries).
    pub logs: Vec<String>,
}

/// A warning or error the engine logged in a thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TraceLog {
    pub at_ms: u64,
    pub error: bool,
    pub text: String,
    pub thread: Option<crate::ids::ThreadId>,
    pub turn: Option<u32>,
}

/// How often one span name was seen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct SpanName {
    pub name: String,
    pub count: u32,
    pub failures: u32,
    pub average_ms: u64,
    pub slowest_ms: u64,
}

/// The trace summary ([`TelemetryCommand::Summary`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TraceSummary {
    /// Spans counted and how many failed.
    pub spans: u32,
    pub failures: u32,
    /// Failed spans, newest first, each with its logs.
    pub latest_failures: Vec<TraceSpan>,
    /// Failure messages by how often they came, most first.
    pub common_failures: Vec<(String, u32)>,
    /// The longest spans, longest first.
    pub slowest: Vec<TraceSpan>,
    /// Span names by how often they came.
    pub top_names: Vec<SpanName>,
    /// Warnings and errors, newest first.
    pub recent_logs: Vec<TraceLog>,
    /// The oldest span or log kept (Unix ms; 0 with none).
    pub kept_since_ms: u64,
}

impl TraceSummary {
    /// Summarizes `spans` and `logs` (any order) since `since_ms`, `limit`
    /// rows per list.
    pub fn build(spans: &[TraceSpan], logs: &[TraceLog], since_ms: u64, limit: usize) -> Self {
        let limit = limit.max(1);
        let kept_since_ms = spans.iter().map(|s| s.started_ms).chain(logs.iter().map(|l| l.at_ms)).min().unwrap_or(0);
        let mut spans: Vec<TraceSpan> = spans.iter().filter(|s| s.started_ms + s.duration_ms >= since_ms).cloned().collect();
        let mut logs: Vec<TraceLog> = logs.iter().filter(|l| l.at_ms >= since_ms).cloned().collect();
        logs.sort_by_key(|l| std::cmp::Reverse(l.at_ms));
        // A span's logs: those of its thread and turn.
        for span in &mut spans {
            span.logs = logs.iter().filter(|l| l.thread == Some(span.thread) && l.turn == Some(span.turn)).map(|l| l.text.clone()).rev().collect();
        }
        spans.sort_by_key(|s| std::cmp::Reverse(s.started_ms));
        let failed: Vec<&TraceSpan> = spans.iter().filter(|s| s.error.is_some()).collect();
        let mut common: Vec<(String, u32)> = Vec::new();
        for span in &failed {
            let message = span.error.clone().unwrap_or_default();
            match common.iter_mut().find(|(m, _)| *m == message) {
                Some((_, n)) => *n += 1,
                None => common.push((message, 1)),
            }
        }
        common.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        common.truncate(limit);
        let mut names: Vec<SpanName> = Vec::new();
        for span in &spans {
            let entry = match names.iter_mut().position(|n| n.name == span.name) {
                Some(ix) => &mut names[ix],
                None => {
                    names.push(SpanName { name: span.name.clone(), ..Default::default() });
                    names.last_mut().expect("just pushed")
                }
            };
            entry.count += 1;
            entry.failures += u32::from(span.error.is_some());
            entry.average_ms += span.duration_ms; // the sum until divided below
            entry.slowest_ms = entry.slowest_ms.max(span.duration_ms);
        }
        for n in &mut names {
            n.average_ms /= u64::from(n.count.max(1));
        }
        names.sort_by(|a, b| b.count.cmp(&a.count).then(a.name.cmp(&b.name)));
        names.truncate(limit);
        let mut slowest = spans.clone();
        slowest.sort_by_key(|s| std::cmp::Reverse(s.duration_ms));
        slowest.truncate(limit);
        Self {
            spans: spans.len() as u32,
            failures: failed.len() as u32,
            latest_failures: failed.into_iter().take(limit).cloned().collect(),
            common_failures: common,
            slowest,
            top_names: names,
            recent_logs: logs.into_iter().take(limit).collect(),
            kept_since_ms,
        }
    }
}

/// How a receiver answered a test.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct EndpointCheck {
    /// The HTTP status, when it answered.
    pub status: Option<u16>,
    pub latency_ms: u64,
    /// Why it couldn't be reached.
    pub error: Option<String>,
}

impl EndpointCheck {
    pub fn ok(&self) -> bool {
        self.status.is_some_and(|s| (200..300).contains(&s))
    }

    /// `Connected · 12 ms`, `Rejected · HTTP 404`, or the error.
    pub fn label(&self) -> String {
        match (self.status, &self.error) {
            (Some(s), _) if (200..300).contains(&s) => format!("Connected · {} ms", self.latency_ms),
            (Some(s), _) => format!("Rejected · HTTP {s}"),
            (None, Some(e)) => e.clone(),
            (None, None) => "Unreachable".into(),
        }
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;
    use crate::ids::ThreadId;

    fn span(thread: u64, turn: u32, name: &str, started: u64, took: u64, error: Option<&str>) -> TraceSpan {
        TraceSpan { name: name.into(), thread: ThreadId(thread), turn, started_ms: started, duration_ms: took, error: error.map(str::to_owned), ..Default::default() }
    }

    #[test]
    fn failures_slow_spans_and_names_are_ranked() {
        let spans = vec![
            span(1, 1, "turn claude", 1_000, 500, None),
            span(1, 2, "turn claude", 2_000, 9_000, Some("rate limited")),
            span(2, 1, "turn codex", 3_000, 100, Some("rate limited")),
            span(2, 2, "turn codex", 4_000, 300, Some("The agent stopped")),
            span(3, 1, "turn codex", 5_000, 200, None),
        ];
        let logs = vec![
            TraceLog { at_ms: 2_500, error: false, text: "Slow tool".into(), thread: Some(ThreadId(1)), turn: Some(2) },
            TraceLog { at_ms: 4_100, error: true, text: "Exited".into(), thread: Some(ThreadId(2)), turn: Some(2) },
        ];
        let s = TraceSummary::build(&spans, &logs, 0, 2);
        assert_eq!((s.spans, s.failures), (5, 3));
        assert_eq!(s.latest_failures.iter().map(|f| (f.thread.0, f.turn)).collect::<Vec<_>>(), [(2, 2), (2, 1)]);
        assert_eq!(s.latest_failures[0].logs, ["Exited"]);
        assert_eq!(s.common_failures[0], ("rate limited".to_owned(), 2));
        assert_eq!(s.slowest[0].duration_ms, 9_000);
        assert_eq!(s.slowest[0].logs, ["Slow tool"]);
        assert_eq!(s.top_names[0].name, "turn codex");
        assert_eq!((s.top_names[0].count, s.top_names[0].failures, s.top_names[0].average_ms), (3, 2, 200));
        assert_eq!(s.recent_logs[0].text, "Exited");
        assert_eq!(s.kept_since_ms, 1_000);
        let later = TraceSummary::build(&spans, &logs, 4_000, 10);
        assert_eq!(later.spans, 3, "a span still running at the cut counts");
    }
}
