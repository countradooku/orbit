//! Telemetry export to the user's own OTLP receiver (see
//! [`crate::telemetry`] for the payloads). Off until an endpoint is set in
//! `<data>/telemetry.json`; then finished turns become spans and counters,
//! and failed turns and thread warnings become log records, sent in
//! batches every [`FLUSH_EVERY`]. A batch that can't be sent is dropped
//! (with a log line), never retried forever or written to disk.

use std::path::Path;
use std::time::{Duration, Instant};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Orchestrator, Outcome};
use crate::telemetry::{self, LogRecord, TurnRecord};

const FILE: &str = "telemetry.json";
const FLUSH_EVERY: Duration = Duration::from_secs(10);
/// Records held at most between flushes (a receiver that is down doesn't
/// grow memory).
const MAX_PENDING: usize = 1_000;
/// Spans and logs kept in memory for the trace summary, newest last.
const KEEP_SPANS: usize = 2_000;
const KEEP_LOGS: usize = 1_000;

#[derive(Default)]
pub(crate) struct TelemetryState {
    loaded: bool,
    settings: TelemetrySettings,
    turns: Vec<TurnRecord>,
    logs: Vec<LogRecord>,
    /// Metrics cover the time since this (Unix ms).
    window_from_ms: u64,
    last_flush: Option<Instant>,
    /// The recent spans and warnings for [`TelemetryCommand::Summary`],
    /// kept whether or not anything is exported.
    recent_spans: std::collections::VecDeque<TraceSpan>,
    recent_logs: std::collections::VecDeque<TraceLog>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Saved {
    #[serde(default)]
    traces_url: String,
    #[serde(default)]
    metrics_url: String,
    #[serde(default)]
    logs_url: String,
}

fn load(dir: &Path) -> TelemetrySettings {
    let Ok(text) = std::fs::read_to_string(dir.join(FILE)) else { return TelemetrySettings::default() };
    match sonic_rs::from_str::<Saved>(&text) {
        Ok(s) => TelemetrySettings { traces_url: s.traces_url, metrics_url: s.metrics_url, logs_url: s.logs_url }.trimmed(),
        Err(e) => {
            log::warn!("{FILE}: unreadable ({e}); telemetry export is off");
            TelemetrySettings::default()
        }
    }
}

fn save(dir: &Path, s: &TelemetrySettings) -> Result<(), String> {
    let saved = Saved { traces_url: s.traces_url.clone(), metrics_url: s.metrics_url.clone(), logs_url: s.logs_url.clone() };
    let text = sonic_rs::to_string_pretty(&saved).map_err(|e| e.to_string())?;
    let path = dir.join(FILE);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| format!("Couldn’t save the telemetry settings: {e}"))
}

/// POSTs one OTLP/JSON body; the status and how long it took.
async fn post(url: String, body: String) -> EndpointCheck {
    let started = Instant::now();
    let headers = [("content-type", "application/json".to_owned())];
    match crate::forge::http::send_with("POST", &url, &headers, Some(body.into_bytes()), Duration::from_secs(10)).await {
        Ok(response) => EndpointCheck { status: Some(response.status), latency_ms: started.elapsed().as_millis() as u64, error: None },
        Err(e) => EndpointCheck { status: None, latency_ms: started.elapsed().as_millis() as u64, error: Some(e.to_string()) },
    }
}

impl Orchestrator {
    fn telemetry_state(&mut self) -> &mut TelemetryState {
        if !self.telemetry.loaded {
            self.telemetry.loaded = true;
            self.telemetry.settings = load(self.store.dir());
            self.telemetry.window_from_ms = now_ms();
        }
        &mut self.telemetry
    }

    pub(crate) fn telemetry_command(&mut self, command: TelemetryCommand) -> Outcome {
        match command {
            TelemetryCommand::Get => {
                let settings = self.telemetry_state().settings.clone();
                Outcome::Ready(Ok(Reply::Telemetry(TelemetryReply::Settings(settings))))
            }
            TelemetryCommand::Set(settings) => Outcome::Ready(self.telemetry_set(settings)),
            TelemetryCommand::Summary { since_ms, limit } => {
                let state = self.telemetry_state();
                let (spans, logs) = (state.recent_spans.make_contiguous().to_vec(), state.recent_logs.make_contiguous().to_vec());
                let summary = TraceSummary::build(&spans, &logs, since_ms, limit.clamp(1, 100) as usize);
                Outcome::Ready(Ok(Reply::Telemetry(TelemetryReply::Summary(Box::new(summary)))))
            }
            TelemetryCommand::Test { url } => {
                let url = url.trim().to_owned();
                if let Err(e) = telemetry::check_url(&url).and_then(|()| if url.is_empty() { Err("Enter an address first.".into()) } else { Ok(()) }) {
                    return Outcome::Ready(Err(e));
                }
                let body = telemetry::empty_for(&url);
                Outcome::Deferred(Box::pin(async move { Ok(Reply::Telemetry(TelemetryReply::Check(post(url, body).await))) }))
            }
        }
    }

    fn telemetry_set(&mut self, settings: TelemetrySettings) -> CommandResult {
        let settings = settings.trimmed();
        for url in [&settings.traces_url, &settings.metrics_url, &settings.logs_url] {
            telemetry::check_url(url)?;
        }
        save(self.store.dir(), &settings)?;
        let state = self.telemetry_state();
        state.settings = settings.clone();
        if !settings.enabled() {
            state.turns.clear();
            state.logs.clear();
        }
        Ok(Reply::Telemetry(TelemetryReply::Settings(settings)))
    }

    /// A turn finished: a span and counters, and a log record when it
    /// didn't complete.
    pub(crate) fn telemetry_turn(&mut self, record: TurnRecord) {
        let state = self.telemetry_state();
        if state.recent_spans.len() >= KEEP_SPANS {
            state.recent_spans.pop_front();
        }
        state.recent_spans.push_back(TraceSpan {
            name: format!("turn {}", record.provider.id()),
            thread: record.thread,
            turn: record.turn,
            model: record.model.clone(),
            started_ms: record.started_ms,
            duration_ms: record.ended_ms.saturating_sub(record.started_ms),
            error: record.error.clone(),
            logs: Vec::new(),
        });
        if !state.settings.enabled() || state.turns.len() >= MAX_PENDING {
            return;
        }
        if let Some(error) = &record.error
            && state.logs.len() < MAX_PENDING
        {
            state.logs.push(LogRecord {
                at_ms: record.ended_ms,
                error: true,
                text: format!("Turn {} ended: {error}", record.turn),
                thread: Some(record.thread),
                turn: Some(record.turn),
            });
        }
        state.turns.push(record);
    }

    /// A warning or error shown in a thread.
    pub(crate) fn telemetry_notice(&mut self, thread: ThreadId, turn: u32, level: NoticeLevel, text: &str) {
        if level == NoticeLevel::Info {
            return;
        }
        let state = self.telemetry_state();
        if state.recent_logs.len() >= KEEP_LOGS {
            state.recent_logs.pop_front();
        }
        state.recent_logs.push_back(TraceLog {
            at_ms: now_ms(),
            error: level == NoticeLevel::Error,
            text: text.to_owned(),
            thread: Some(thread),
            turn: (turn > 0).then_some(turn),
        });
        if state.settings.logs_url.is_empty() || state.logs.len() >= MAX_PENDING {
            return;
        }
        state.logs.push(LogRecord {
            at_ms: now_ms(),
            error: level == NoticeLevel::Error,
            text: text.to_owned(),
            thread: Some(thread),
            turn: (turn > 0).then_some(turn),
        });
    }

    pub(crate) fn telemetry_tick(&mut self) {
        if !self.telemetry.loaded || self.telemetry.last_flush.is_some_and(|t| t.elapsed() < FLUSH_EVERY) {
            return;
        }
        self.telemetry_flush();
    }

    /// Sends what is pending, in the background.
    pub(crate) fn telemetry_flush(&mut self) {
        let state = self.telemetry_state();
        state.last_flush = Some(Instant::now());
        if state.turns.is_empty() && state.logs.is_empty() {
            return;
        }
        let (turns, logs) = (std::mem::take(&mut state.turns), std::mem::take(&mut state.logs));
        let (from, to) = (state.window_from_ms, now_ms());
        state.window_from_ms = to;
        let s = state.settings.clone();
        let mut sends = Vec::new();
        if !s.traces_url.is_empty() && !turns.is_empty() {
            sends.push((s.traces_url.clone(), telemetry::traces(&turns)));
        }
        if !s.metrics_url.is_empty() && !turns.is_empty() {
            sends.push((s.metrics_url.clone(), telemetry::metrics(&turns, from, to)));
        }
        if !s.logs_url.is_empty() && !logs.is_empty() {
            sends.push((s.logs_url.clone(), telemetry::logs(&logs)));
        }
        for (url, body) in sends {
            tokio::spawn(async move {
                let check = post(url.clone(), body).await;
                if !check.ok() {
                    log::warn!("telemetry export to {url}: {}", check.label());
                }
            });
        }
    }
}

#[cfg(test)]
pub(crate) fn tests_load(dir: &Path) -> TelemetrySettings {
    load(dir)
}
