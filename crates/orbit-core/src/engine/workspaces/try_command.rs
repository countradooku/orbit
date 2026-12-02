//! The script editor's Test: a command run once in the project's folder,
//! bounded in time and output.
//!
//! It runs through the user's shell (the same one run targets use), with
//! stdin closed, in a process group of its own so stopping it stops what it
//! started (`npm run dev` runs node under a shell). A command still running
//! after the limit is a server that started: it is stopped and what it
//! printed comes back.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use orbit_proto::TriedCommand;
use tokio::io::AsyncReadExt as _;

/// Bytes of output kept: the end, where errors and addresses are.
const OUTPUT_BYTES: usize = 6 * 1024;
/// Once the command exited, how long its pipes may still be read (a child
/// it left behind keeps them open).
const DRAIN: Duration = Duration::from_millis(300);

/// What to run, made on the engine's thread from the project.
pub(crate) struct TryRun {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) cwd: PathBuf,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) limit: Duration,
}

pub(crate) async fn run(spec: TryRun) -> Result<TriedCommand, String> {
    let started = Instant::now();
    let mut cmd = tokio::process::Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (key, value) in &spec.env {
        cmd.env(key, value);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Couldn’t start your shell ({}): {e}", spec.program.display()))?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let (mut out_buf, mut err_buf) = ([0u8; 4096], [0u8; 4096]);
    let (mut out_done, mut err_done) = (false, false);
    let mut output = Output::default();
    let deadline = tokio::time::sleep(spec.limit);
    tokio::pin!(deadline);
    let status = loop {
        tokio::select! {
            n = out.read(&mut out_buf), if !out_done => match n {
                Ok(0) | Err(_) => out_done = true,
                Ok(n) => output.push(&out_buf[..n]),
            },
            n = err.read(&mut err_buf), if !err_done => match n {
                Ok(0) | Err(_) => err_done = true,
                Ok(n) => output.push(&err_buf[..n]),
            },
            status = child.wait() => break status.ok(),
            _ = &mut deadline => break None,
        }
    };
    let still_running = status.is_none();
    if still_running {
        stop(&mut child).await;
    }
    // What is left in the pipes, briefly: a server's last lines, or the
    // tail of a command that just ended.
    let _ = tokio::time::timeout(DRAIN, async {
        loop {
            tokio::select! {
                n = out.read(&mut out_buf), if !out_done => match n {
                    Ok(0) | Err(_) => out_done = true,
                    Ok(n) => output.push(&out_buf[..n]),
                },
                n = err.read(&mut err_buf), if !err_done => match n {
                    Ok(0) | Err(_) => err_done = true,
                    Ok(n) => output.push(&err_buf[..n]),
                },
                else => break,
            }
        }
    })
    .await;
    Ok(TriedCommand {
        code: status.and_then(|s| s.code()),
        still_running,
        output: output.text(),
        ms: started.elapsed().as_millis() as u64,
    })
}

/// Stops the command and everything it started.
async fn stop(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        #[cfg(unix)]
        {
            // The group's id is the shell's: `kill -TERM -<pgid>`.
            let _ = tokio::process::Command::new("kill")
                .args(["-TERM", &format!("-{pid}")])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
        #[cfg(windows)]
        {
            let _ = tokio::process::Command::new("taskkill")
                .args(["/T", "/F", "/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
    }
    // A command that ignores TERM goes anyway.
    if tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_err() {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

/// The end of the output, as text.
#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    cut: bool,
}

impl Output {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > OUTPUT_BYTES * 2 {
            let drop = self.bytes.len() - OUTPUT_BYTES;
            self.bytes.drain(..drop);
            self.cut = true;
        }
    }

    fn text(&self) -> String {
        let start = self.bytes.len().saturating_sub(OUTPUT_BYTES);
        let text = String::from_utf8_lossy(&self.bytes[start..]);
        let mut text = strip_escapes(&text).replace("\r\n", "\n");
        if self.cut || start > 0 {
            // Start on a whole line.
            if let Some(nl) = text.find('\n') {
                text.drain(..=nl);
            }
            text.insert_str(0, "…\n");
        }
        text.trim_end().to_owned()
    }
}

/// Text without terminal escapes: colours (`ESC [ … m`), titles and links
/// (`ESC ] … BEL`).
fn strip_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                // Parameters, then one final byte in @..~.
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn spec(script: &str, limit: Duration) -> TryRun {
        TryRun {
            program: "sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: std::env::temp_dir(),
            env: vec![("GREETING".into(), "hello".into())],
            limit,
        }
    }

    #[tokio::test]
    async fn a_command_that_ends_gives_its_code_and_output() {
        let tried = run(spec("echo \"$GREETING\"; echo oops >&2; exit 3", Duration::from_secs(10))).await.unwrap();
        assert_eq!(tried.code, Some(3));
        assert!(!tried.still_running);
        assert!(tried.output.contains("hello") && tried.output.contains("oops"), "{:?}", tried.output);
    }

    #[tokio::test]
    async fn a_server_is_stopped_with_what_it_printed() {
        let started = Instant::now();
        let tried = run(spec("echo listening on http://localhost:5173; sleep 30 & wait", Duration::from_millis(500))).await.unwrap();
        assert!(tried.still_running);
        assert_eq!(tried.code, None);
        assert!(tried.output.contains("http://localhost:5173"), "{:?}", tried.output);
        // The sleep it started went with it: nothing held the pipes open.
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn escapes_are_removed() {
        assert_eq!(strip_escapes("\x1b[32mok\x1b[0m \x1b]0;title\x07done"), "ok done");
    }

    #[test]
    fn long_output_keeps_its_end_from_a_whole_line() {
        let mut output = Output::default();
        for i in 0..2_000 {
            output.push(format!("line {i}\n").as_bytes());
        }
        let text = output.text();
        assert!(text.starts_with("…\nline "), "{}", &text[..20]);
        assert!(text.ends_with("line 1999"));
        assert!(text.len() <= OUTPUT_BYTES + 4);
    }
}
