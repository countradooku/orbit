//! The trace summary (`TelemetryCommand::Summary`): every finished turn is
//! a span, kept in memory whether or not telemetry is exported.

use orbit_proto::*;

use super::Harness;

#[test]
fn finished_turns_are_summarized_without_any_export() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "hello");
    h.wait("turn to finish", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let Reply::Telemetry(TelemetryReply::Summary(summary)) =
        h.call(Command::Telemetry(TelemetryCommand::Summary { since_ms: 0, limit: 10 }))
    else {
        panic!()
    };
    assert_eq!((summary.spans, summary.failures), (1, 0));
    assert_eq!(summary.top_names[0].name, "turn claude");
    assert_eq!((summary.slowest[0].thread, summary.slowest[0].turn), (id, 1));
    let Reply::Telemetry(TelemetryReply::Summary(later)) =
        h.call(Command::Telemetry(TelemetryCommand::Summary { since_ms: u64::MAX / 2, limit: 10 }))
    else {
        panic!()
    };
    assert_eq!(later.spans, 0, "nothing since then");
}
