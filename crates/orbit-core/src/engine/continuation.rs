//! Continuing a thread on another machine ([`HostCommand::ContinueElsewhere`]).
//!
//! The sending host packs the thread: a handoff of its conversation, a git
//! bundle of the commits no remote has, the uncommitted edits as a binary
//! diff against HEAD, and the files git doesn't track yet. It hands that to
//! the linked machine ([`crate::delegate::Delegate::continue_thread`]),
//! whose engine receives it ([`HostCommand::ReceiveContinuation`]): it
//! finds the same repository among its projects (by `origin`, else by
//! name), starts a thread on a fresh worktree, and once the worktree is
//! ready brings the commits, edits and files in and keeps the handoff for
//! the thread's next message. The sending thread then settles with a note
//! saying where it went.
//!
//! An agent can propose it (`continue_elsewhere`): the user sees a confirm
//! card in the thread and nothing moves until they allow it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Outcome, Orchestrator};
use super::sessions::{HANDOFF_TOKENS, build_handoff};

/// Untracked files carried, and their size.
const FILES_MAX: usize = 200;
const FILE_BYTES_MAX: u64 = 5 * 1024 * 1024;
const TOTAL_BYTES_MAX: u64 = 50 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct ContinuationState {
    /// Threads received from another machine, waiting for their worktree.
    pending: HashMap<ThreadId, Continuation>,
}

async fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = tokio::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("git didn't start: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(format!("git {} failed: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

async fn git_text(dir: &Path, args: &[&str]) -> Result<String, String> {
    git(dir, args).await.map(|o| String::from_utf8_lossy(&o).trim().to_owned())
}

/// `git@github.com:a/b.git`, `https://github.com/a/b` and `ssh://…/a/b.git`
/// are one repository.
pub fn same_remote(a: &str, b: &str) -> bool {
    fn norm(url: &str) -> String {
        let u = url.trim().trim_end_matches('/').trim_end_matches(".git").to_lowercase();
        let u = u.split("://").nth(1).map(str::to_owned).unwrap_or(u);
        let u = u.rsplit_once('@').map(|(_, rest)| rest.to_owned()).unwrap_or(u);
        u.replacen(':', "/", 1)
    }
    !a.trim().is_empty() && norm(a) == norm(b)
}

/// This computer's name, for "continued from …".
fn host_name() -> String {
    let from_env = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).ok().filter(|n| !n.trim().is_empty());
    from_env
        .or_else(|| {
            let out = std::process::Command::new("hostname").output().ok()?;
            Some(String::from_utf8_lossy(&out.stdout).trim().to_owned()).filter(|n| !n.is_empty())
        })
        .unwrap_or_else(|| "another machine".to_owned())
}

/// Whether a path from the other machine stays inside the folder.
fn safe_relative(path: &str) -> bool {
    let p = Path::new(path);
    !path.is_empty() && p.is_relative() && p.components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// Packs the thread's work in `dir`.
async fn pack(dir: PathBuf, mut c: Continuation) -> Result<Continuation, String> {
    c.remote_url = git_text(&dir, &["remote", "get-url", "origin"])
        .await
        .map_err(|_| "This thread's repository has no origin remote, so the other machine can't find it.".to_owned())?;
    c.head = git_text(&dir, &["rev-parse", "HEAD"]).await?;
    c.branch = git_text(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await.unwrap_or_default();
    let unpushed = git_text(&dir, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).await.unwrap_or_default();
    if unpushed.parse::<u64>().unwrap_or(0) > 0 {
        let file = std::env::temp_dir().join(format!("orbit-continue-{}.bundle", uuid::Uuid::new_v4().simple()));
        let path = file.display().to_string();
        let made = git(&dir, &["bundle", "create", &path, "HEAD", "--not", "--remotes"]).await;
        let bytes = std::fs::read(&file);
        let _ = std::fs::remove_file(&file);
        made?;
        c.bundle = bytes.map_err(|e| format!("Couldn't read the bundle: {e}"))?;
    }
    c.patch = git(&dir, &["diff", "--binary", "HEAD"]).await?;
    let listed = git(&dir, &["ls-files", "--others", "--exclude-standard", "-z"]).await?;
    let mut total = 0u64;
    for name in listed.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let name = String::from_utf8_lossy(name).into_owned();
        let Ok(meta) = std::fs::metadata(dir.join(&name)) else { continue };
        if !meta.is_file() {
            continue;
        }
        if c.files.len() >= FILES_MAX || meta.len() > FILE_BYTES_MAX || total + meta.len() > TOTAL_BYTES_MAX {
            return Err(format!(
                "There are too many new files to carry (at most {FILES_MAX}, 5 MB each, 50 MB in all): commit or ignore some first."
            ));
        }
        total += meta.len();
        let bytes = std::fs::read(dir.join(&name)).map_err(|e| format!("Couldn't read {name}: {e}"))?;
        c.files.push((name, bytes));
    }
    Ok(c)
}

/// Brings a continuation's work into a fresh worktree.
async fn unpack(dir: PathBuf, c: &Continuation) -> Result<String, String> {
    // The commits the bundle builds on, and the head if it was pushed.
    let _ = git(&dir, &["fetch", "--quiet", "origin"]).await;
    let mut said = Vec::new();
    if c.bundle.is_empty() {
        git(&dir, &["reset", "--quiet", "--hard", &c.head])
            .await
            .map_err(|e| format!("The commit it was on ({}) isn't here: {e}", &c.head[..c.head.len().min(10)]))?;
    } else {
        let file = std::env::temp_dir().join(format!("orbit-continued-{}.bundle", uuid::Uuid::new_v4().simple()));
        std::fs::write(&file, &c.bundle).map_err(|e| format!("Couldn't write the bundle: {e}"))?;
        let path = file.display().to_string();
        let fetched = git(&dir, &["fetch", "--quiet", &path, "HEAD"]).await;
        let _ = std::fs::remove_file(&file);
        fetched.map_err(|e| format!("Its commits didn't come over: {e}"))?;
        git(&dir, &["reset", "--quiet", "--hard", "FETCH_HEAD"]).await?;
        let count = git_text(&dir, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).await.unwrap_or_default();
        said.push(format!("{} unpushed commit{}", count, if count == "1" { "" } else { "s" }));
    }
    if !c.patch.is_empty() {
        let file = std::env::temp_dir().join(format!("orbit-continued-{}.diff", uuid::Uuid::new_v4().simple()));
        std::fs::write(&file, &c.patch).map_err(|e| format!("Couldn't write the edits: {e}"))?;
        let path = file.display().to_string();
        let applied = git(&dir, &["apply", "--binary", "--whitespace=nowarn", &path]).await;
        let _ = std::fs::remove_file(&file);
        applied.map_err(|e| format!("Its uncommitted edits didn't apply: {e}"))?;
        said.push("uncommitted edits".into());
    }
    for (name, bytes) in &c.files {
        if !safe_relative(name) {
            return Err(format!("“{name}” isn't a path inside the repository."));
        }
        let target = dir.join(name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't make {}: {e}", parent.display()))?;
        }
        std::fs::write(&target, bytes).map_err(|e| format!("Couldn't write {name}: {e}"))?;
    }
    if !c.files.is_empty() {
        said.push(format!("{} new file{}", c.files.len(), if c.files.len() == 1 { "" } else { "s" }));
    }
    Ok(said.join(", "))
}

impl Orchestrator {
    /// `HostCommand::ContinueElsewhere`.
    pub(crate) fn continue_elsewhere(&mut self, thread: ThreadId, machine: String) -> Outcome {
        match self.prepare_continuation(thread, &machine) {
            Ok(outcome) => outcome,
            Err(e) => Outcome::Ready(Err(e)),
        }
    }

    fn prepare_continuation(&mut self, thread: ThreadId, machine: &str) -> Result<Outcome, String> {
        let record = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
        if record.status.is_busy() || record.queued > 0 {
            return Err("It is working: stop it or let it finish first.".into());
        }
        let delegate = self.delegate.clone().ok_or("This host can't reach other machines.")?;
        let project = record.project.and_then(|p| self.store.project(p)).cloned().ok_or("Only threads in a project can move to another machine.")?;
        let dir = PathBuf::from(record.workspace.worktree.clone().unwrap_or_else(|| project.path.clone()));
        let items = self.store.load_timeline(thread).map_err(|e| e.to_string())?.items().to_vec();
        let name = self.display_name(&self.instance_of(&record.config));
        let handoff = build_handoff(&items, &name, &name, HANDOFF_TOKENS);
        let base = Continuation {
            from: host_name(),
            title: record.title.clone(),
            project: project.name.clone(),
            handoff: handoff.context.clone(),
            handoff_turns: record.turns,
            ..Default::default()
        };
        let machine = machine.trim().to_owned();
        let tx = self.internal_tx.clone();
        Ok(Outcome::Deferred(Box::pin(async move {
            let packed = pack(dir, base).await?;
            let reply = delegate.continue_thread(&machine, packed).await?;
            let (there, id) = (reply.machine.clone(), reply.thread.clone());
            super::forge::on_engine(&tx, move |o| {
                o.notice(
                    thread,
                    NoticeLevel::Info,
                    format!("Continued on {there} (thread {id}): the conversation, unpushed commits, uncommitted edits and new files went with it. Reply there."),
                );
                let _ = o.patch_thread(thread, ThreadPatch { settled: Some(true), ..Default::default() });
                Ok(Reply::Done)
            })
            .await?;
            Ok(Reply::Text(reply.thread))
        })))
    }

    /// `HostCommand::ReceiveContinuation`: finds the repository and starts
    /// the thread on a worktree; the work comes in once it is ready.
    pub(crate) fn receive_continuation(&mut self, c: Continuation) -> Outcome {
        let projects: Vec<(ProjectId, String, String)> = self.store.projects().iter().map(|p| (p.id, p.path.clone(), p.name.clone())).collect();
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let mut found = None;
            for (id, path, _) in &projects {
                if let Ok(url) = git_text(Path::new(path), &["remote", "get-url", "origin"]).await
                    && same_remote(&url, &c.remote_url)
                {
                    found = Some(*id);
                    break;
                }
            }
            let found = found
                .or_else(|| projects.iter().find(|(_, _, name)| name.eq_ignore_ascii_case(&c.project)).map(|(id, _, _)| *id))
                .ok_or_else(|| format!("This machine has no project for {}: add it here first.", c.remote_url))?;
            super::forge::on_engine(&tx, move |o| o.start_continued(found, c)).await
        }))
    }

    fn start_continued(&mut self, project: ProjectId, c: Continuation) -> CommandResult {
        let config = self.store.defaults().clone();
        let Reply::Thread(id) = self.create_thread(Some(project), config, true)? else {
            return Err("The thread didn't start.".into());
        };
        let title = if c.title.trim().is_empty() { format!("Continued from {}", c.from) } else { c.title.clone() };
        self.update_thread(id, |t| t.title = title);
        self.notice(id, NoticeLevel::Info, format!("Continued from {}: bringing its work over once the worktree is ready…", c.from));
        self.continuation.pending.insert(id, c);
        // Already ready (no worktree was needed after all)?
        if let Some(path) = self.store.thread(id).and_then(|t| t.workspace.worktree.clone()) {
            self.continuation_ready(id, Some(path));
        }
        Ok(Reply::Thread(id))
    }

    /// The worktree of a thread is ready: a continued thread's work comes in.
    pub(crate) fn continuation_ready(&mut self, thread: ThreadId, worktree: Option<String>) {
        let Some(c) = self.continuation.pending.remove(&thread) else { return };
        let Some(dir) = worktree.map(PathBuf::from) else {
            self.notice(thread, NoticeLevel::Warning, "The worktree didn't come up, so the work from the other machine isn't here.".into());
            return;
        };
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            let result = unpack(dir, &c).await;
            let _ = super::forge::on_engine(&tx, move |o| {
                match result {
                    Ok(what) => {
                        let what = if what.is_empty() { "nothing beyond its commit".to_owned() } else { what };
                        o.notice(thread, NoticeLevel::Info, format!("Brought over from {}: {what}.", c.from));
                    }
                    Err(e) => o.notice(thread, NoticeLevel::Warning, format!("Some of the work from {} didn't come over: {e}", c.from)),
                }
                let handoff = Handoff { from: c.from.clone(), context: c.handoff.clone(), turns: c.handoff_turns, ..Default::default() };
                let turn = o.store.thread(thread).map(|t| t.turns).unwrap_or(0);
                o.put_item(thread, Item { id: ItemId::new(), turn, status: ItemStatus::Done, body: ItemBody::Handoff(handoff) });
                o.runtimes.entry(thread).or_default().handoff = Some(c.handoff);
                Ok(Reply::Done)
            })
            .await;
        });
    }

    /// Moves the user agreed to (an agent's `continue_elsewhere`), once the
    /// turn that asked has ended.
    pub(crate) fn run_agreed_moves(&mut self) {
        if self.agent_tools.moves.is_empty() {
            return;
        }
        let ready: Vec<(ThreadId, String)> = self
            .agent_tools
            .moves
            .iter()
            .filter(|(t, _)| self.store.thread(*t).is_none_or(|r| !r.status.is_busy() && r.queued == 0))
            .cloned()
            .collect();
        self.agent_tools.moves.retain(|m| !ready.contains(m));
        for (thread, machine) in ready {
            if self.store.thread(thread).is_none() {
                continue;
            }
            match self.continue_elsewhere(thread, machine.clone()) {
                Outcome::Ready(Err(e)) => self.notice(thread, NoticeLevel::Warning, format!("Couldn't continue on {machine}: {e}")),
                Outcome::Ready(Ok(_)) => {}
                Outcome::Deferred(work) => {
                    let tx = self.internal_tx.clone();
                    tokio::spawn(async move {
                        if let Err(e) = work.await {
                            let _ = super::forge::on_engine(&tx, move |o| {
                                o.notice(thread, NoticeLevel::Warning, format!("Couldn't continue on {machine}: {e}"));
                                Ok(Reply::Done)
                            })
                            .await;
                        }
                    });
                }
            }
        }
    }

    /// The agent's `continue_elsewhere`: a confirm card first.
    pub(crate) fn propose_continue(&mut self, thread: ThreadId, machine: &str, reason: &str) -> RequestKind {
        let _ = thread;
        RequestKind::Tool {
            name: format!("Continue this thread on {}", machine.trim()),
            input: if reason.trim().is_empty() {
                "Moves the conversation, unpushed commits, uncommitted edits and new files there; this thread settles.".to_owned()
            } else {
                reason.trim().to_owned()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_compare_by_repository() {
        assert!(same_remote("git@github.com:acme/api.git", "https://github.com/acme/api"));
        assert!(same_remote("ssh://git@github.com/acme/api.git", "https://github.com/Acme/API/"));
        assert!(!same_remote("https://github.com/acme/api", "https://github.com/acme/web"));
        assert!(!same_remote("", ""));
    }

    #[test]
    fn carried_paths_stay_inside() {
        assert!(safe_relative("src/new.rs"));
        assert!(!safe_relative("../x"));
        assert!(!safe_relative("/etc/passwd"));
        assert!(!safe_relative(""));
    }
}
