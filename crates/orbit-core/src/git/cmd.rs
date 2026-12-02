//! Spawning git and gh: bounded, windowless, non-interactive.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::Ordering;

use tokio::io::AsyncWriteExt;

use super::{Git, GitError, Result};

/// Variables that would point git at another repository or index.
const SCRUBBED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_PREFIX",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
];

#[derive(Default, Clone, Copy)]
pub(crate) struct Opts<'a> {
    pub env: &'a [(&'a str, &'a OsStr)],
    pub stdin: Option<&'a [u8]>,
    /// Run the repository's hooks; off, git uses an empty hooks folder
    /// (see `hooks.rs`).
    pub hooks: bool,
}

pub(crate) struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_owned()
    }
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_owned()
    }
}

pub(crate) fn args<I, S>(args: I) -> Vec<OsString>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    args.into_iter().map(|a| a.as_ref().to_owned()).collect()
}

impl Git {
    /// Runs git and returns its output whatever the exit code.
    pub(crate) async fn git_output<I, S>(&self, cwd: &Path, argv: I, opts: Opts<'_>) -> Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let git = self.inner.git.clone().ok_or(GitError::NotInstalled("git"))?;
        self.exec("git", &git, cwd, args(argv), opts).await
    }

    /// Runs git and returns stdout, or a [`GitError::Failed`].
    pub(crate) async fn git<I, S>(&self, cwd: &Path, argv: I) -> Result<Vec<u8>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.git_with(cwd, argv, Opts::default()).await
    }

    pub(crate) async fn git_with<I, S>(&self, cwd: &Path, argv: I, opts: Opts<'_>) -> Result<Vec<u8>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let argv = args(argv);
        let out = self.git_output(cwd, &argv, opts).await?;
        if out.ok() {
            Ok(out.stdout)
        } else {
            Err(failed("git", &argv, &out))
        }
    }

    /// Runs any program (gh) under the same limits.
    pub(crate) async fn exec(
        &self,
        name: &'static str,
        program: &Path,
        cwd: &Path,
        argv: Vec<OsString>,
        opts: Opts<'_>,
    ) -> Result<Output> {
        let _permit = self.inner.permits.acquire().await.expect("semaphore is never closed");
        let mut child = self.spawn(name, program, cwd, &argv, &opts)?;
        let stdin = child.stdin.take();
        let feed = async {
            if let (Some(mut pipe), Some(data)) = (stdin, opts.stdin) {
                // A failed write means the process exited early; its exit
                // status and stderr tell why.
                let _ = pipe.write_all(data).await;
            }
        };
        let (_, out) = tokio::join!(feed, child.wait_with_output());
        let out = out?;
        Ok(Output { code: out.status.code(), stdout: out.stdout, stderr: out.stderr })
    }

    /// Runs git like [`Self::git_output`], handing every line it prints
    /// (stdout or stderr, progress counters split at carriage returns) to
    /// `on_line` as it comes.
    pub(crate) async fn git_lines<I, S>(&self, cwd: &Path, argv: I, on_line: &mut (dyn FnMut(&str) + Send)) -> Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.git_lines_with(cwd, argv, Opts::default(), on_line).await
    }

    /// [`Self::git_lines`] with options.
    pub(crate) async fn git_lines_with<I, S>(
        &self,
        cwd: &Path,
        argv: I,
        opts: Opts<'_>,
        on_line: &mut (dyn FnMut(&str) + Send),
    ) -> Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        use tokio::io::AsyncReadExt as _;
        let git = self.inner.git.clone().ok_or(GitError::NotInstalled("git"))?;
        let argv = args(argv);
        let _permit = self.inner.permits.acquire().await.expect("semaphore is never closed");
        let mut child = self.spawn("git", &git, cwd, &argv, &opts)?;
        let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let (mut out_line, mut err_line) = (Vec::new(), Vec::new());
        let (mut out_done, mut err_done) = (false, false);
        let mut buf = [0u8; 4096];
        let mut buf2 = [0u8; 4096];
        while !(out_done && err_done) {
            let (n, from_err) = tokio::select! {
                n = out.read(&mut buf), if !out_done => (n?, false),
                n = err.read(&mut buf2), if !err_done => (n?, true),
            };
            let (chunk, line, all, done) = if from_err {
                (&buf2[..n], &mut err_line, &mut stderr, &mut err_done)
            } else {
                (&buf[..n], &mut out_line, &mut stdout, &mut out_done)
            };
            if n == 0 {
                *done = true;
                emit_line(line, on_line);
                continue;
            }
            all.extend_from_slice(chunk);
            for &b in chunk {
                if b == b'\n' || b == b'\r' {
                    emit_line(line, on_line);
                } else {
                    line.push(b);
                }
            }
        }
        let status = child.wait().await?;
        Ok(Output { code: status.code(), stdout, stderr })
    }

    fn spawn(&self, name: &'static str, program: &Path, cwd: &Path, argv: &[OsString], opts: &Opts<'_>) -> Result<tokio::process::Child> {
        self.inner.spawned.fetch_add(1, Ordering::Relaxed);
        let mut cmd = tokio::process::Command::new(program);
        // Orbit's own git commands run no repository hooks.
        if name == "git" && !opts.hooks {
            cmd.arg("-c").arg(format!("core.hooksPath={}", self.no_hooks_dir().display()));
        }
        cmd.args(argv)
            .current_dir(cwd)
            .stdin(if opts.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in SCRUBBED_ENV {
            cmd.env_remove(key);
        }
        // A folder without a repository: git works on Orbit's shadow store,
        // with the folder as its working tree.
        if name == "git" && let Some(shadow) = self.shadow_for(cwd) {
            cmd.env("GIT_DIR", &shadow.git_dir).env("GIT_WORK_TREE", &shadow.root);
        }
        // Never wait on a prompt nobody can see; English messages so errors
        // can be recognized; no opportunistic index writes behind the user.
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("LC_ALL", "C")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1");
        for (k, v) in opts.env {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                GitError::NotInstalled(name)
            } else {
                GitError::Io(e)
            }
        })
    }
}

/// Hands a finished line to `on_line` (when it has text) and clears it.
fn emit_line(line: &mut Vec<u8>, on_line: &mut (dyn FnMut(&str) + Send)) {
    let text = String::from_utf8_lossy(line);
    let text = text.trim();
    if !text.is_empty() {
        on_line(text);
    }
    line.clear();
}

pub(crate) fn failed(program: &str, argv: &[OsString], out: &Output) -> GitError {
    let mut command = program.to_owned();
    for a in argv.iter().take(6) {
        command.push(' ');
        command.push_str(&a.to_string_lossy());
    }
    if argv.len() > 6 {
        command.push_str(" …");
    }
    let mut stderr = out.stderr_text();
    if stderr.is_empty() {
        stderr = out.stdout_text();
    }
    if stderr.len() > 2000 {
        let mut cut = 2000;
        while !stderr.is_char_boundary(cut) {
            cut -= 1;
        }
        stderr.truncate(cut);
    }
    GitError::Failed { command, code: out.code, stderr }
}

/// Splits NUL-terminated output into UTF-8 fields.
pub(crate) fn nul_fields(bytes: &[u8]) -> impl Iterator<Item = String> + '_ {
    bytes.split(|&b| b == 0).filter(|f| !f.is_empty()).map(|f| String::from_utf8_lossy(f).into_owned())
}

/// The first line of output, trimmed.
pub(crate) fn first_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.lines().next().unwrap_or_default().trim().to_owned()
}
