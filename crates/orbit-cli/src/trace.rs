//! `orbit trace summary`: the engine's latest and most common failures,
//! its slowest spans, the span names seen most, and recent warnings and
//! errors with the logs of each span, over a window (`--since`).

use orbit_proto::*;
use serde_json::{Map, Value, json};

use crate::conn::Conn;
use crate::error::CliError;
use crate::exec::{Outcome, duration};

pub async fn summary(conn: &Conn, args: &Map<String, Value>) -> Result<Outcome, CliError> {
    let since = duration(args.get("since").and_then(Value::as_str).unwrap_or("24h"))?;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10).clamp(1, 100) as u32;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let since_ms = since.map_or(0, |d| now.saturating_sub(d.as_millis() as u64));
    let reply = conn.call(Command::Telemetry(TelemetryCommand::Summary { since_ms, limit })).await?;
    let Reply::Telemetry(TelemetryReply::Summary(summary)) = reply else {
        return Err(CliError::engine("This host’s engine is older and can’t summarize traces."));
    };
    Ok(Outcome::ok(to_json(&summary), render(&summary, now)))
}

fn span_json(s: &TraceSpan) -> Value {
    json!({
        "name": s.name, "thread": s.thread.to_string(), "turn": s.turn, "model": s.model,
        "started_ms": s.started_ms, "duration_ms": s.duration_ms, "error": s.error, "logs": s.logs,
    })
}

pub fn to_json(s: &TraceSummary) -> Value {
    json!({
        "spans": s.spans,
        "failures": s.failures,
        "latest_failures": s.latest_failures.iter().map(span_json).collect::<Vec<_>>(),
        "common_failures": s.common_failures.iter().map(|(m, n)| json!({"message": m, "count": n})).collect::<Vec<_>>(),
        "slowest": s.slowest.iter().map(span_json).collect::<Vec<_>>(),
        "top_names": s.top_names.iter().map(|n| json!({"name": n.name, "count": n.count, "failures": n.failures, "average_ms": n.average_ms, "slowest_ms": n.slowest_ms})).collect::<Vec<_>>(),
        "recent_logs": s.recent_logs.iter().map(|l| json!({"at_ms": l.at_ms, "error": l.error, "text": l.text, "thread": l.thread.map(|t| t.to_string()), "turn": l.turn})).collect::<Vec<_>>(),
        "kept_since_ms": s.kept_since_ms,
    })
}

fn seconds(ms: u64) -> String {
    if ms >= 60_000 { format!("{}m{:02}s", ms / 60_000, (ms / 1000) % 60) } else { format!("{:.1}s", ms as f64 / 1000.) }
}

fn ago(now: u64, at: u64) -> String {
    let s = now.saturating_sub(at) / 1000;
    match s {
        0..60 => format!("{s}s ago"),
        60..3600 => format!("{}m ago", s / 60),
        3600..86_400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

pub fn render(s: &TraceSummary, now: u64) -> String {
    let mut out = format!("{} spans, {} failed.\n", s.spans, s.failures);
    if s.spans == 0 && s.recent_logs.is_empty() {
        out.push_str("Nothing in this window. The engine keeps recent spans in memory since it started.\n");
        return out;
    }
    if !s.latest_failures.is_empty() {
        out.push_str("\nLatest failures\n");
        for f in &s.latest_failures {
            out.push_str(&format!("  {}  {} turn {}  {}  {}\n", ago(now, f.started_ms), f.thread, f.turn, f.name, f.error.as_deref().unwrap_or("")));
            for log in &f.logs {
                out.push_str(&format!("      {log}\n"));
            }
        }
    }
    if !s.common_failures.is_empty() {
        out.push_str("\nMost common failures\n");
        for (message, n) in &s.common_failures {
            out.push_str(&format!("  {n:>4}×  {message}\n"));
        }
    }
    if !s.slowest.is_empty() {
        out.push_str("\nSlowest spans\n");
        for span in &s.slowest {
            out.push_str(&format!("  {:>8}  {}  {} turn {}\n", seconds(span.duration_ms), span.name, span.thread, span.turn));
        }
    }
    if !s.top_names.is_empty() {
        out.push_str("\nTop span names\n");
        for n in &s.top_names {
            out.push_str(&format!("  {:>4}×  {}  (average {}, slowest {}, {} failed)\n", n.count, n.name, seconds(n.average_ms), seconds(n.slowest_ms), n.failures));
        }
    }
    if !s.recent_logs.is_empty() {
        out.push_str("\nRecent warnings and errors\n");
        for l in &s.recent_logs {
            let level = if l.error { "error" } else { "warning" };
            let place = l.thread.map(|t| format!(" {t}{}", l.turn.map(|n| format!(" turn {n}")).unwrap_or_default())).unwrap_or_default();
            out.push_str(&format!("  {}  {level}{place}  {}\n", ago(now, l.at_ms), l.text));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_reads_as_sections() {
        let span = TraceSpan { name: "turn codex".into(), thread: ThreadId(3), turn: 2, started_ms: 10_000, duration_ms: 75_000, error: Some("rate limited".into()), logs: vec!["Exited".into()], ..Default::default() };
        let s = TraceSummary {
            spans: 1,
            failures: 1,
            latest_failures: vec![span.clone()],
            common_failures: vec![("rate limited".into(), 1)],
            slowest: vec![span],
            top_names: vec![SpanName { name: "turn codex".into(), count: 1, failures: 1, average_ms: 75_000, slowest_ms: 75_000 }],
            recent_logs: vec![],
            kept_since_ms: 10_000,
        };
        let text = render(&s, 130_000);
        assert!(text.starts_with("1 spans, 1 failed."));
        assert!(text.contains("Latest failures\n  2m ago"));
        assert!(text.contains("      Exited"));
        assert!(text.contains("1m15s  turn codex"));
        assert_eq!(to_json(&s)["common_failures"][0]["count"], 1);
        assert!(render(&TraceSummary::default(), 0).contains("Nothing in this window"));
    }
}
