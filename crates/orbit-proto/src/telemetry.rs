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
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TelemetryReply {
    Settings(TelemetrySettings),
    Check(EndpointCheck),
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
