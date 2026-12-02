//! Cloning a repository into a new project ([`WorkspaceCommand::Clone`]).
//!
//! The clone runs in a task: git's own progress (`Receiving objects: 45%`)
//! goes out as [`Event::CloneProgress`], a clone that prints nothing new
//! for [`CLONE_STALL_SECONDS`] is reported stalled (and goes on), and
//! Cancel stops git. A clone that fails or is cancelled leaves no folder
//! behind; one that finishes is added as a project, which reads its
//! checked-in configuration as any added project does.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use orbit_proto::*;

use super::super::orchestrator::{CommandResult, Internal, Orchestrator, Outcome};
use crate::git::Git;

/// How long a clone may print nothing before it is reported stalled.
fn stall_after() -> Duration {
    if cfg!(test) { Duration::from_millis(600) } else { Duration::from_secs(CLONE_STALL_SECONDS) }
}

impl Orchestrator {
    /// `WorkspaceCommand::Clone`: checks the source and destination, then
    /// clones in a task.
    pub(crate) fn start_clone(&mut self, source: String, parent: String, name: String) -> Outcome {
        match self.prepare_clone(&source, &parent, &name) {
            Ok((url, folder, made)) => {
                self.workspaces.next_clone += 1;
                let id = self.workspaces.next_clone;
                let (cancel, cancelled) = tokio::sync::oneshot::channel();
                self.workspaces.clones.insert(id, cancel);
                let state = CloneState {
                    id,
                    url,
                    folder: folder.display().to_string(),
                    phase: ClonePhase::Running,
                    stage: "Starting".into(),
                    percent: None,
                    stalled: false,
                };
                self.emit(Event::CloneProgress(Box::new(state.clone())));
                tokio::spawn(run(self.git.clone(), self.internal_tx.clone(), state, made, cancelled));
                Outcome::Ready(Ok(Reply::Workspace(WorkspaceReply::CloneStarted(id))))
            }
            Err(problem) => Outcome::Ready(Err(problem)),
        }
    }

    /// The address, the destination, and whether the destination is to be
    /// made (else it is an empty folder that stays).
    fn prepare_clone(&self, source: &str, parent: &str, name: &str) -> Result<(String, PathBuf, bool), String> {
        let found = clone_source(source)
            .ok_or_else(|| format!("“{}” isn’t a repository address or owner/name.", source.trim()))?;
        let name = if name.trim().is_empty() { found.name } else { name.trim().to_owned() };
        if let Some(problem) = new_project_name_error(&name) {
            return Err(problem.into());
        }
        let folder = super::access::parent_folder(parent)?.join(&name);
        let parent = folder.parent().ok_or("Pick a folder to clone into.")?;
        if !parent.is_dir() {
            return Err(format!("“{}” is not a folder.", parent.display()));
        }
        if self.store.projects().iter().any(|p| Path::new(&p.path) == folder) {
            return Err(format!("“{}” is already a project.", folder.display()));
        }
        let made = !folder.exists();
        if !made && !std::fs::read_dir(&folder).is_ok_and(|mut d| d.next().is_none()) {
            return Err(format!("“{}” already exists. Pick another name, or add it with Add project.", folder.display()));
        }
        Ok((found.url, folder, made))
    }

    /// `WorkspaceCommand::CancelClone`.
    pub(crate) fn cancel_clone(&mut self, id: u64) -> CommandResult {
        let cancel = self.workspaces.clones.remove(&id).ok_or("That clone has already finished.")?;
        let _ = cancel.send(());
        Ok(Reply::Done)
    }

    /// A clone ended: a finished one becomes a project.
    fn clone_ended(&mut self, mut state: CloneState) {
        self.workspaces.clones.remove(&state.id);
        if matches!(state.phase, ClonePhase::Running) {
            state.phase = match self.add_project(&state.folder) {
                Ok(Reply::Project(project)) => ClonePhase::Done(project),
                Ok(_) => ClonePhase::Failed("The clone couldn’t be added as a project.".into()),
                Err(problem) => ClonePhase::Failed(problem),
            };
        }
        self.emit(Event::CloneProgress(Box::new(state)));
    }
}

/// Runs git clone, reporting progress and stalls until it ends or is
/// cancelled, then hands the result to the engine.
async fn run(
    git: Git,
    tx: crossfire::MTx<crossfire::mpsc::List<Internal>>,
    mut state: CloneState,
    made: bool,
    mut cancelled: tokio::sync::oneshot::Receiver<()>,
) {
    let send = |state: &CloneState| {
        let state = state.clone();
        let _ = tx.send(Internal::Run(Box::new(move |o: &mut Orchestrator| o.emit(Event::CloneProgress(Box::new(state))))));
    };
    let folder = PathBuf::from(&state.folder);
    let parent = folder.parent().map(Path::to_owned).unwrap_or_else(|| folder.clone());
    let (lines, mut progress) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut on_line = move |line: &str| {
        let _ = lines.send(line.to_owned());
    };
    let mut last_line = String::new();
    let ended = {
        let argv = [std::ffi::OsString::from("clone"), "--progress".into(), "--".into(), state.url.clone().into(), folder.clone().into()];
        let clone = git.git_lines(&parent, argv, &mut on_line);
        tokio::pin!(clone);
        let mut heard = Instant::now();
        let mut tick = tokio::time::interval(stall_after() / 4);
        loop {
            tokio::select! {
                out = &mut clone => break Some(out),
                _ = &mut cancelled => break None,
                Some(line) = progress.recv() => {
                    heard = Instant::now();
                    let stalled = std::mem::replace(&mut state.stalled, false);
                    if let Some((stage, percent)) = parse_progress(&line) {
                        if stalled || stage != state.stage || percent != state.percent {
                            state.stage = stage;
                            state.percent = percent;
                            send(&state);
                        }
                    } else if stalled {
                        send(&state);
                    }
                    last_line = line;
                }
                _ = tick.tick() => {
                    if !state.stalled && heard.elapsed() >= stall_after() {
                        state.stalled = true;
                        send(&state);
                    }
                }
            }
        }
        // Dropping the clone here stops git (it is killed on drop).
    };
    state.stalled = false;
    match ended {
        Some(Ok(out)) if out.ok() => {}
        Some(Ok(out)) => {
            let message = failure(&out.stderr_text(), &last_line);
            remove_clone(&folder, made).await;
            state.phase = ClonePhase::Failed(message);
        }
        Some(Err(err)) => {
            remove_clone(&folder, made).await;
            state.phase = ClonePhase::Failed(err.to_string());
        }
        None => {
            remove_clone(&folder, made).await;
            state.phase = ClonePhase::Cancelled;
        }
    }
    let _ = tx.send(Internal::Run(Box::new(move |o: &mut Orchestrator| o.clone_ended(state))));
}

/// What went wrong, in git's words: its `fatal:` line, else its last line.
fn failure(stderr: &str, last_line: &str) -> String {
    let fatal = stderr.lines().rev().find_map(|l| l.trim().strip_prefix("fatal:").map(str::trim));
    let text = fatal.or_else(|| stderr.lines().rev().map(str::trim).find(|l| !l.is_empty())).unwrap_or(last_line).trim();
    if text.is_empty() { "git clone failed.".into() } else { format!("git clone failed: {text}") }
}

/// Takes away what a failed or cancelled clone wrote: the folder it made,
/// or the contents of the empty folder it was given. Git's processes can
/// hold files for a moment after they are stopped (Windows), so it tries
/// a few times.
async fn remove_clone(folder: &Path, made: bool) {
    let folder = folder.to_owned();
    let _ = tokio::task::spawn_blocking(move || {
        for attempt in 0..20 {
            let done = if made {
                !folder.exists() || std::fs::remove_dir_all(&folder).is_ok()
            } else {
                std::fs::read_dir(&folder).is_ok_and(|entries| {
                    entries.flatten().all(|e| {
                        let path = e.path();
                        if path.is_dir() { std::fs::remove_dir_all(&path).is_ok() } else { std::fs::remove_file(&path).is_ok() }
                    })
                })
            };
            if done {
                return;
            }
            std::thread::sleep(Duration::from_millis(50 * (attempt + 1)));
        }
        log::warn!("couldn’t remove what a stopped clone wrote in {}", folder.display());
    })
    .await;
}

/// A progress line as `(stage, percent)`: `Receiving objects:  45% (9/20)`
/// is `("Receiving objects", Some(45))`; the server's lines lose their
/// `remote:`; `Cloning into 'x'...` is `("Cloning", None)`.
fn parse_progress(line: &str) -> Option<(String, Option<u8>)> {
    let line = line.trim();
    let line = line.strip_prefix("remote:").map(str::trim).unwrap_or(line);
    if line.starts_with("Cloning into") {
        return Some(("Cloning".into(), None));
    }
    let (stage, rest) = line.split_once(':')?;
    let stage = stage.trim();
    // Git's stages are capitalized (`warning:` and `fatal:` are not).
    if !stage.starts_with(|c: char| c.is_uppercase()) || stage.len() > 40 || !stage.chars().all(|c| c.is_alphabetic() || c == ' ') {
        return None;
    }
    let percent = rest.split_once('%').and_then(|(n, _)| n.trim().rsplit(' ').next()?.parse::<u8>().ok()).map(|p| p.min(100));
    Some((stage.to_owned(), percent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines_read_as_stage_and_percent() {
        assert_eq!(parse_progress("Receiving objects:  45% (450/1000), 1.20 MiB | 2.3 MiB/s"), Some(("Receiving objects".into(), Some(45))));
        assert_eq!(parse_progress("remote: Counting objects: 100% (12/12), done."), Some(("Counting objects".into(), Some(100))));
        assert_eq!(parse_progress("Resolving deltas:   7% (1/14)"), Some(("Resolving deltas".into(), Some(7))));
        assert_eq!(parse_progress("Cloning into 'app'..."), Some(("Cloning".into(), None)));
        assert_eq!(parse_progress("remote: Enumerating objects: 30, done."), Some(("Enumerating objects".into(), None)));
        assert_eq!(parse_progress("warning: You appear to have cloned an empty repository."), None);
        assert_eq!(parse_progress("fatal: repository 'x' not found"), None);
    }

    #[test]
    fn failures_quote_gits_fatal_line() {
        let stderr = "Cloning into 'x'...\nremote: Repository not found.\nfatal: repository 'https://github.com/a/x.git/' not found\n";
        assert_eq!(failure(stderr, ""), "git clone failed: repository 'https://github.com/a/x.git/' not found");
        assert_eq!(failure("", "Receiving objects: 3%"), "git clone failed: Receiving objects: 3%");
        assert_eq!(failure("", ""), "git clone failed.");
    }
}
