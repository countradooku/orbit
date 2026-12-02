//! Crash reports that stay on the phone, and the text "Copy diagnostics"
//! puts on the clipboard.
//!
//! Nothing here sends anything anywhere (Orbit has no telemetry): a panic
//! in the app or the core writes a small report into the app's private
//! folder ([`install_crash_reporter`]); the app lists them, and the user
//! shares them, with what the app knows about its connection, by copying
//! [`OrbitCore::diagnostics`] where they choose. The text names hosts and
//! how they are reached, never their addresses, tokens, keys or codes.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::core::OrbitCore;

/// The folder under the app's data folder that holds the reports.
pub const CRASH_FOLDER: &str = "crashes";
/// How many reports are kept; the oldest go first.
pub const KEEP_CRASHES: usize = 20;

/// What the app says about itself in reports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppFacts {
    /// "0.1.0 (1)".
    pub version: String,
    /// "iOS 26.1", "Android 16".
    pub system: String,
    /// "iPhone", "iPad", "Android tablet".
    pub device: String,
}

/// One crash, as written when it happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashReport {
    /// Its file's name, to delete it.
    pub id: String,
    /// When it happened (Unix ms).
    pub at_ms: u64,
    /// What the panic said.
    pub message: String,
    /// Where: `file:line:column`.
    pub location: String,
    /// The thread it happened on.
    pub thread: String,
    pub backtrace: String,
    pub app: AppFacts,
}

impl CrashReport {
    /// One line for a list: "crash: message (at location)".
    pub fn headline(&self) -> String {
        let message = self.message.lines().next().unwrap_or_default();
        if self.location.is_empty() { message.to_owned() } else { format!("{message} (at {})", self.location) }
    }
}

struct Reporter {
    folder: PathBuf,
    app: AppFacts,
}

static REPORTER: OnceLock<Reporter> = OnceLock::new();

/// Writes a report into `data_dir/crashes` whenever something panics, then
/// lets the panic go on as before (the app's other hooks still run). Call
/// once, as early as possible; later calls change nothing.
pub fn install_crash_reporter(data_dir: &Path, app: AppFacts) {
    let folder = data_dir.join(CRASH_FOLDER);
    if REPORTER.set(Reporter { folder, app }).is_err() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(reporter) = REPORTER.get() {
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "A panic without a message".to_owned());
            let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
            let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
            let backtrace = std::backtrace::Backtrace::force_capture().to_string();
            let _ = write_report(&reporter.folder, &reporter.app, message, location, thread, backtrace);
        }
        previous(info);
    }));
}

/// Writes one report and trims the folder; returns its id.
pub fn write_report(
    folder: &Path,
    app: &AppFacts,
    message: String,
    location: String,
    thread: String,
    backtrace: String,
) -> std::io::Result<String> {
    std::fs::create_dir_all(folder)?;
    let at_ms = orbit_proto::now_ms();
    let mut n = 0;
    let id = loop {
        let id = format!("{at_ms:013}-{n}.json");
        if !folder.join(&id).exists() {
            break id;
        }
        n += 1;
    };
    let report = CrashReport { id: id.clone(), at_ms, message, location, thread, backtrace, app: app.clone() };
    let json = serde_json::to_vec_pretty(&report).map_err(std::io::Error::other)?;
    std::fs::write(folder.join(&id), json)?;
    let mut names = report_names(folder);
    while names.len() > KEEP_CRASHES {
        let oldest = names.remove(0);
        let _ = std::fs::remove_file(folder.join(oldest));
    }
    Ok(id)
}

/// The reports' file names, oldest first.
fn report_names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|dir| {
            dir.filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|name| name.ends_with(".json"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// The reports in `data_dir`, newest first. Unreadable files are skipped.
pub fn crash_reports(data_dir: &Path) -> Vec<CrashReport> {
    let folder = data_dir.join(CRASH_FOLDER);
    let mut reports: Vec<CrashReport> = report_names(&folder)
        .into_iter()
        .filter_map(|name| {
            let bytes = std::fs::read(folder.join(&name)).ok()?;
            let mut report: CrashReport = serde_json::from_slice(&bytes).ok()?;
            report.id = name;
            Some(report)
        })
        .collect();
    reports.reverse();
    reports
}

/// Deletes one report (`Some(id)`) or all of them.
pub fn delete_crash_reports(data_dir: &Path, id: Option<&str>) {
    let folder = data_dir.join(CRASH_FOLDER);
    for name in report_names(&folder) {
        if id.is_none_or(|id| id == name) {
            let _ = std::fs::remove_file(folder.join(name));
        }
    }
}

fn time(ms: u64) -> String {
    if ms == 0 {
        return "never".to_owned();
    }
    // UTC, from the Unix time: days to a civil date (Howard Hinnant's
    // algorithm), so no clock crate is needed.
    let secs = ms / 1000;
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", rest / 3600, rest % 3600 / 60)
}

impl OrbitCore {
    /// What the user copies to report a problem: the app and system, each
    /// paired computer (its name, how it is reached, when it last
    /// connected; no address, token or key), the connection now, the
    /// changes waiting to be sent, and the crash reports with the newest
    /// in full. Nothing leaves the phone unless the user pastes it
    /// somewhere.
    pub fn diagnostics(&self, data_dir: &Path, app: &AppFacts) -> String {
        let mut out = String::new();
        let line = |out: &mut String, text: String| {
            out.push_str(&text);
            out.push('\n');
        };
        line(&mut out, "Orbit mobile diagnostics".to_owned());
        line(&mut out, format!("Made {}", time(orbit_proto::now_ms())));
        line(&mut out, format!("App {} · {} · {}", app.version, app.system, app.device));
        line(&mut out, format!("Protocol {}", orbit_proto::PROTOCOL_VERSION));
        out.push('\n');

        let connection = self.connection();
        let summaries = self.host_summaries();
        line(&mut out, format!("Computers ({})", summaries.len()));
        for summary in &summaries {
            let marker = if summary.current { "* " } else { "  " };
            line(
                &mut out,
                format!(
                    "{marker}{} · {} · {} · last connected {}",
                    summary.host.name,
                    summary.route_label,
                    summary.summary,
                    time(summary.host.last_connected_ms)
                ),
            );
        }
        let phase = format!("{:?}", connection.phase);
        let reason = if connection.reason.is_empty() { String::new() } else { format!(": {}", connection.reason) };
        line(&mut out, format!("Connection: {phase}{reason}"));
        let outbox = self.outbox();
        line(&mut out, format!("Changes waiting to be sent: {}{}", outbox.items.len(), if outbox.sending { " (sending)" } else { "" }));
        for change in &outbox.items {
            line(&mut out, format!("  {} · {}", change.label, time(change.queued_ms)));
        }
        out.push('\n');

        let reports = crash_reports(data_dir);
        line(&mut out, format!("Crash reports ({})", reports.len()));
        for report in &reports {
            line(&mut out, format!("  {} · {} · {}", time(report.at_ms), report.app.version, report.headline()));
        }
        if let Some(newest) = reports.first() {
            out.push('\n');
            line(&mut out, format!("Newest crash, on thread {}:", newest.thread));
            line(&mut out, newest.message.clone());
            line(&mut out, newest.backtrace.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> AppFacts {
        AppFacts { version: "0.1.0 (1)".into(), system: "iOS 26.1".into(), device: "iPad".into() }
    }

    #[test]
    fn reports_are_written_listed_newest_first_trimmed_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(CRASH_FOLDER);
        for n in 0..(KEEP_CRASHES + 3) {
            write_report(&folder, &facts(), format!("boom {n}"), "src/lib.rs:1:2".into(), "main".into(), String::new()).unwrap();
        }
        let reports = crash_reports(dir.path());
        assert_eq!(reports.len(), KEEP_CRASHES);
        assert_eq!(reports[0].message, format!("boom {}", KEEP_CRASHES + 2));
        assert_eq!(reports.last().unwrap().message, "boom 3");
        assert_eq!(reports[0].headline(), format!("boom {} (at src/lib.rs:1:2)", KEEP_CRASHES + 2));
        delete_crash_reports(dir.path(), Some(&reports[0].id));
        assert_eq!(crash_reports(dir.path()).len(), KEEP_CRASHES - 1);
        delete_crash_reports(dir.path(), None);
        assert!(crash_reports(dir.path()).is_empty());
    }

    #[test]
    fn a_panic_leaves_a_report_and_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        install_crash_reporter(dir.path(), facts());
        let result = std::thread::Builder::new().name("worker".into()).spawn(|| panic!("the parser fell over")).unwrap().join();
        assert!(result.is_err(), "the panic still unwinds");
        // (Another test's panic could land here too: find this one.)
        let reports = crash_reports(dir.path());
        let report = reports.iter().find(|r| r.message == "the parser fell over").expect("a report");
        assert_eq!(report.thread, "worker");
        assert!(report.location.contains("diagnostics.rs"), "{}", report.location);
        assert_eq!(report.app, facts());
    }

    #[test]
    fn diagnostics_say_what_is_known_and_no_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let core = OrbitCore::new(dir.path().to_string_lossy().into_owned(), crate::new_cache_key()).unwrap();
        let host = core.add_host("ws://192.168.1.20:7840/".into(), "secret-token".into(), "Desk".into()).unwrap();
        write_report(&dir.path().join(CRASH_FOLDER), &facts(), "boom".into(), "a.rs:1:1".into(), "main".into(), "trace".into())
            .unwrap();
        let text = core.diagnostics(dir.path(), &facts());
        assert!(text.contains("App 0.1.0 (1) · iOS 26.1 · iPad"), "{text}");
        assert!(text.contains("Desk · Local network"), "{text}");
        assert!(text.contains("Connection: Offline"), "{text}");
        assert!(text.contains("Changes waiting to be sent: 0"), "{text}");
        assert!(text.contains("Crash reports (1)"), "{text}");
        assert!(text.contains("boom (at a.rs:1:1)"), "{text}");
        assert!(!text.contains("secret-token") && !text.contains("192.168.1.20"), "{text}");
        assert!(!text.contains(&host.id), "{text}");
    }

    #[test]
    fn times_read_as_utc_dates() {
        assert_eq!(time(0), "never");
        assert_eq!(time(1_700_000_000_000), "2023-11-14 22:13 UTC");
    }
}
