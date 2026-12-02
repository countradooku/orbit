//! OTLP/HTTP JSON for the user's own telemetry receiver
//! (`orbit_proto::telemetry`): one span per finished turn, turn, token and
//! cost counters, and log records for failed turns and warnings.
//!
//! A turn's trace id is derived from its thread and turn number
//! ([`turn_trace_id`]), so any client can name it (Copy trace ID) without
//! the engine storing it, and it matches what the receiver got.

use orbit_proto::*;
use sonic_rs::{Value, json};

/// The 32-hex-digit trace id of a thread's turn.
pub fn turn_trace_id(thread: ThreadId, turn: u32) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"orbit-turn-trace");
    hasher.update(&thread.0.to_le_bytes());
    hasher.update(&turn.to_le_bytes());
    hex(&hasher.finalize().as_bytes()[..16])
}

/// The 16-hex-digit span id of a turn's span.
pub fn turn_span_id(thread: ThreadId, turn: u32) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"orbit-turn-span");
    hasher.update(&thread.0.to_le_bytes());
    hasher.update(&turn.to_le_bytes());
    hex(&hasher.finalize().as_bytes()[..8])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A finished turn, as telemetry reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnRecord {
    pub thread: ThreadId,
    pub turn: u32,
    pub provider: ProviderKind,
    /// The provider instance (account) id.
    pub instance: String,
    pub model: String,
    pub started_ms: u64,
    pub ended_ms: u64,
    pub usage: Usage,
    /// `None` when it completed; else what happened (`interrupted`,
    /// `rate limited`, or the failure's message).
    pub error: Option<String>,
}

/// A log record: a failed turn or a warning shown in a thread.
#[derive(Clone, Debug, PartialEq)]
pub struct LogRecord {
    pub at_ms: u64,
    pub error: bool,
    pub text: String,
    pub thread: Option<ThreadId>,
    pub turn: Option<u32>,
}

fn string(key: &str, value: impl Into<String>) -> Value {
    json!({ "key": key, "value": { "stringValue": value.into() } })
}

fn int(key: &str, value: u64) -> Value {
    // OTLP/JSON carries 64-bit integers as strings.
    json!({ "key": key, "value": { "intValue": value.to_string() } })
}

fn resource() -> Value {
    json!({
        "attributes": [
            string("service.name", "orbit"),
            string("service.version", env!("CARGO_PKG_VERSION")),
            string("os.type", std::env::consts::OS),
        ]
    })
}

fn scope() -> Value {
    json!({ "name": "orbit", "version": env!("CARGO_PKG_VERSION") })
}

fn nanos(ms: u64) -> String {
    (u128::from(ms) * 1_000_000).to_string()
}

fn turn_attributes(t: &TurnRecord) -> Vec<Value> {
    vec![
        string("orbit.thread.id", t.thread.to_string()),
        int("orbit.turn", u64::from(t.turn)),
        string("gen_ai.system", t.provider.id()),
        string("orbit.account", t.instance.clone()),
        string("gen_ai.request.model", t.model.clone()),
        int("gen_ai.usage.input_tokens", t.usage.input_tokens),
        int("gen_ai.usage.output_tokens", t.usage.output_tokens),
        int("orbit.usage.cache_read_tokens", t.usage.cache_read_tokens),
        int("orbit.usage.cache_write_tokens", t.usage.cache_write_tokens),
        int("orbit.usage.cost_micros", t.usage.cost_micros),
    ]
}

/// `/v1/traces`: one span per turn.
pub fn traces(turns: &[TurnRecord]) -> String {
    let spans: Vec<Value> = turns
        .iter()
        .map(|t| {
            let status = match &t.error {
                None => json!({ "code": 1 }),
                Some(message) => json!({ "code": 2, "message": message.clone() }),
            };
            json!({
                "traceId": turn_trace_id(t.thread, t.turn),
                "spanId": turn_span_id(t.thread, t.turn),
                "name": format!("turn {}", t.turn),
                "kind": 1,
                "startTimeUnixNano": nanos(t.started_ms),
                "endTimeUnixNano": nanos(t.ended_ms),
                "attributes": turn_attributes(t),
                "status": status,
            })
        })
        .collect();
    json!({ "resourceSpans": [{ "resource": resource(), "scopeSpans": [{ "scope": scope(), "spans": spans }] }] }).to_string()
}

/// `/v1/metrics`: turns, tokens by kind and cost since `from_ms`, per
/// provider and model, as delta sums.
pub fn metrics(turns: &[TurnRecord], from_ms: u64, to_ms: u64) -> String {
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<(&str, &str), (u64, Usage)> = BTreeMap::new();
    for t in turns {
        let entry = groups.entry((t.provider.id(), t.model.as_str())).or_default();
        entry.0 += 1;
        entry.1.add_turn(&t.usage);
    }
    let point = |provider: &str, model: &str, value: u64, extra: Option<Value>| {
        let mut attributes = vec![string("gen_ai.system", provider), string("gen_ai.request.model", model)];
        attributes.extend(extra);
        json!({
            "asInt": value.to_string(),
            "startTimeUnixNano": nanos(from_ms),
            "timeUnixNano": nanos(to_ms),
            "attributes": attributes,
        })
    };
    let sum = |name: &str, unit: &str, description: &str, points: Vec<Value>| {
        json!({
            "name": name,
            "unit": unit,
            "description": description,
            "sum": { "aggregationTemporality": 1, "isMonotonic": true, "dataPoints": points },
        })
    };
    let mut turns_points = Vec::new();
    let mut token_points = Vec::new();
    let mut cost_points = Vec::new();
    for ((provider, model), (count, u)) in &groups {
        turns_points.push(point(provider, model, *count, None));
        for (kind, value) in [
            ("input", u.input_tokens),
            ("output", u.output_tokens),
            ("cache_read", u.cache_read_tokens),
            ("cache_write", u.cache_write_tokens),
        ] {
            token_points.push(point(provider, model, value, Some(string("gen_ai.token.type", kind))));
        }
        cost_points.push(point(provider, model, u.cost_micros, None));
    }
    let metrics = vec![
        sum("orbit.turns", "{turn}", "Finished turns", turns_points),
        sum("gen_ai.client.token.usage", "{token}", "Tokens used by finished turns", token_points),
        sum("orbit.cost", "u$", "Cost of finished turns, in millionths of a US dollar", cost_points),
    ];
    json!({ "resourceMetrics": [{ "resource": resource(), "scopeMetrics": [{ "scope": scope(), "metrics": metrics }] }] }).to_string()
}

/// `/v1/logs`.
pub fn logs(records: &[LogRecord]) -> String {
    let records: Vec<Value> = records
        .iter()
        .map(|r| {
            let mut attributes = Vec::new();
            if let Some(thread) = r.thread {
                attributes.push(string("orbit.thread.id", thread.to_string()));
            }
            let mut record = json!({
                "timeUnixNano": nanos(r.at_ms),
                "severityNumber": if r.error { 17 } else { 13 },
                "severityText": if r.error { "ERROR" } else { "WARN" },
                "body": { "stringValue": r.text.clone() },
                "attributes": attributes,
            });
            if let (Some(thread), Some(turn)) = (r.thread, r.turn) {
                use sonic_rs::JsonValueMutTrait as _;
                if let Some(object) = record.as_object_mut() {
                    object.insert("traceId", turn_trace_id(thread, turn).as_str());
                    object.insert("spanId", turn_span_id(thread, turn).as_str());
                }
            }
            record
        })
        .collect();
    json!({ "resourceLogs": [{ "resource": resource(), "scopeLogs": [{ "scope": scope(), "logRecords": records }] }] }).to_string()
}

/// An empty export for `url`'s signal (by its path), which a receiver
/// accepts without recording anything: what Test sends.
pub fn empty_for(url: &str) -> String {
    if url.contains("metrics") {
        r#"{"resourceMetrics":[]}"#.into()
    } else if url.contains("logs") {
        r#"{"resourceLogs":[]}"#.into()
    } else {
        r#"{"resourceSpans":[]}"#.into()
    }
}

/// Whether `url` may receive telemetry: `https://` anywhere, plain
/// `http://` only to this computer.
pub fn check_url(url: &str) -> Result<(), String> {
    if url.is_empty() {
        return Ok(());
    }
    let (scheme, rest) = url.split_once("://").ok_or_else(|| format!("“{url}” isn’t an address: start it with http:// or https://."))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority.rsplit_once(':').map_or(authority, |(h, _)| h),
    };
    match scheme {
        "https" if !host.is_empty() => Ok(()),
        "http" if matches!(host, "localhost" | "127.0.0.1" | "::1") => Ok(()),
        "http" => Err(format!("Use https:// for {host}: plain http:// only reaches this computer.")),
        _ => Err(format!("“{url}” isn’t an http:// or https:// address.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};

    fn turn(error: Option<&str>) -> TurnRecord {
        TurnRecord {
            thread: ThreadId(7),
            turn: 3,
            provider: ProviderKind::Claude,
            instance: "claude".into(),
            model: "opus".into(),
            started_ms: 1_000,
            ended_ms: 4_500,
            usage: Usage { input_tokens: 100, output_tokens: 20, cost_micros: 900, ..Default::default() },
            error: error.map(str::to_owned),
        }
    }

    #[test]
    fn trace_ids_are_stable_per_turn() {
        let id = turn_trace_id(ThreadId(7), 3);
        assert_eq!(id.len(), 32);
        assert_eq!(id, turn_trace_id(ThreadId(7), 3));
        assert_ne!(id, turn_trace_id(ThreadId(7), 4));
        assert_eq!(turn_span_id(ThreadId(7), 3).len(), 16);
    }

    #[test]
    fn a_turn_is_a_span_with_its_usage() {
        let body: Value = sonic_rs::from_str(&traces(&[turn(None), turn(Some("rate limited"))])).unwrap();
        let spans = body["resourceSpans"][0]["scopeSpans"][0]["spans"].as_array().unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0]["traceId"].as_str(), Some(turn_trace_id(ThreadId(7), 3).as_str()));
        assert_eq!(spans[0]["startTimeUnixNano"].as_str(), Some("1000000000"));
        assert_eq!(spans[0]["status"]["code"].as_u64(), Some(1));
        assert_eq!(spans[1]["status"]["message"].as_str(), Some("rate limited"));
        let attrs = spans[0]["attributes"].as_array().unwrap();
        assert!(attrs.iter().any(|a| a["key"].as_str() == Some("gen_ai.usage.input_tokens") && a["value"]["intValue"].as_str() == Some("100")));
    }

    #[test]
    fn metrics_sum_per_model_and_logs_carry_the_trace() {
        let body: Value = sonic_rs::from_str(&metrics(&[turn(None), turn(None)], 0, 10)).unwrap();
        let metrics = body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"].as_array().unwrap();
        assert_eq!(metrics[0]["sum"]["dataPoints"][0]["asInt"].as_str(), Some("2"));
        assert_eq!(metrics[1]["sum"]["dataPoints"].as_array().unwrap().len(), 4, "one point per token kind");
        assert_eq!(metrics[2]["sum"]["dataPoints"][0]["asInt"].as_str(), Some("1800"));
        let log = LogRecord { at_ms: 5, error: true, text: "failed".into(), thread: Some(ThreadId(7)), turn: Some(3) };
        let body: Value = sonic_rs::from_str(&logs(&[log])).unwrap();
        let record = &body["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0];
        assert_eq!(record["severityText"].as_str(), Some("ERROR"));
        assert_eq!(record["traceId"].as_str(), Some(turn_trace_id(ThreadId(7), 3).as_str()));
    }

    #[test]
    fn plain_http_only_reaches_this_computer() {
        assert!(check_url("").is_ok());
        assert!(check_url("http://localhost:4318/v1/traces").is_ok());
        assert!(check_url("http://127.0.0.1:4318/v1/logs").is_ok());
        assert!(check_url("http://[::1]:4318/v1/logs").is_ok());
        assert!(check_url("https://otel.example.com/v1/traces").is_ok());
        assert!(check_url("http://otel.example.com/v1/traces").unwrap_err().contains("https"));
        assert!(check_url("ftp://x").is_err());
        assert!(check_url("localhost:4318").is_err());
        assert_eq!(empty_for("http://localhost:4318/v1/metrics"), r#"{"resourceMetrics":[]}"#);
    }
}
