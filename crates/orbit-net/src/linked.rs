//! Linked machines for the engine ([`orbit_core::delegate::Delegate`]):
//! starting a thread on another Orbit host and following it, or reading one
//! of its threads, from this host.
//!
//! The machines are the ones the user linked (`<data>/linked-machines.json`:
//! a name, the host's address and a token for it, written when the user
//! answers an agent's link request or links one in Settings › Hosts). Each
//! task opens its own connection, waits for the host's snapshot, does its
//! work and closes; nothing stays connected between tasks.

use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_core::delegate::{Delegate, DelegateFuture, DelegateReply, DelegateTask, LinkedThread};
use orbit_proto::*;

use crate::client::RemoteClient;
use crate::state::ClientState;
use crate::{ConnectionStatus, Update};

/// How long a connection may take.
const CONNECT: Duration = Duration::from_secs(15);
/// How long a delegated turn may run.
const TURN: Duration = Duration::from_secs(6 * 3600);

/// One linked machine.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Machine {
    pub name: String,
    pub address: String,
    #[serde(default)]
    pub token: String,
}

/// The machines linked on the host whose data folder is `data_dir`.
pub fn machines(data_dir: &Path) -> Vec<Machine> {
    std::fs::read_to_string(data_dir.join("linked-machines.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// `host:port` → `ws://host:port/`.
fn url_of(address: &str) -> String {
    let a = address.trim();
    let url = if a.contains("://") || a.starts_with("pipe:") || a.starts_with("unix:") { a.to_owned() } else { format!("ws://{a}") };
    if url.contains("://") && !url.ends_with('/') { format!("{url}/") } else { url }
}

/// The engine's way to linked machines.
pub struct LinkedMachines {
    data_dir: PathBuf,
}

impl LinkedMachines {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self { data_dir: data_dir.into() }
    }

    fn machine(&self, name: &str) -> Result<Machine, String> {
        let list = machines(&self.data_dir);
        list.iter().find(|m| m.name.eq_ignore_ascii_case(name.trim())).cloned().ok_or_else(|| {
            let known: Vec<&str> = list.iter().map(|m| m.name.as_str()).collect();
            if known.is_empty() {
                format!("No machine is linked as “{name}”. Link one in Settings › Hosts, or let an agent ask.")
            } else {
                format!("No machine is linked as “{name}”; linked: {}.", known.join(", "))
            }
        })
    }
}

/// A connection with its state, synced until dropped.
struct Session {
    client: RemoteClient,
    state: ClientState,
    updates: crossfire::AsyncRx<crossfire::mpsc::List<Update>>,
    name: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.client.close();
    }
}

impl Session {
    async fn open(machine: &Machine) -> Result<Session, String> {
        let client = RemoteClient::connect(url_of(&machine.address), machine.token.clone()).map_err(|e| e.to_string())?;
        let updates = client.updates().ok_or("The connection has no updates.")?;
        let mut session = Session { client, state: ClientState::default(), updates, name: machine.name.clone() };
        let deadline = tokio::time::Instant::now() + CONNECT;
        let mut reset = false;
        loop {
            let update = match tokio::time::timeout_at(deadline, session.updates.recv()).await {
                Ok(Ok(u)) => u,
                Ok(Err(_)) => return Err(format!("{} closed the connection.", machine.name)),
                Err(_) => return Err(format!("{} didn't answer in time.", machine.name)),
            };
            match update {
                Update::Status(ConnectionStatus::Disconnected { reason }) => return Err(format!("Couldn't reach {}: {reason}", machine.name)),
                Update::Status(ConnectionStatus::Connected) if reset => {
                    session.state.apply(vec![update]);
                    return Ok(session);
                }
                Update::Reset(_) => {
                    reset = true;
                    session.state.apply(vec![update]);
                }
                other => {
                    session.state.apply(vec![other]);
                }
            }
        }
    }

    async fn call(&mut self, command: Command) -> Result<Reply, String> {
        let rx = self.client.call(command);
        // Keep the state current while the call runs.
        let mut reply = Box::pin(rx.recv_async());
        loop {
            tokio::select! {
                r = &mut reply => return r.map_err(|_| format!("{} closed the connection.", self.name))?,
                u = self.updates.recv() => match u {
                    Ok(u) => drop(self.state.apply(vec![u])),
                    Err(_) => return Err(format!("{} closed the connection.", self.name)),
                },
            }
        }
    }

    /// Applies updates until `done` holds or `limit` passes.
    async fn until(&mut self, limit: Duration, done: impl Fn(&ClientState) -> bool) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + limit;
        while !done(&self.state) {
            match tokio::time::timeout_at(deadline, self.updates.recv()).await {
                Ok(Ok(u)) => drop(self.state.apply(vec![u])),
                Ok(Err(_)) => return Err(format!("{} closed the connection.", self.name)),
                Err(_) => return Err(format!("{} took too long.", self.name)),
            }
        }
        Ok(())
    }

    /// A project there by path or name.
    fn project(&self, wanted: &str) -> Result<Option<ProjectId>, String> {
        let wanted = wanted.trim();
        if wanted.is_empty() {
            return Ok(None);
        }
        let found = self.state.projects.iter().find(|p| p.path == wanted || p.name.eq_ignore_ascii_case(wanted));
        found.map(|p| Some(p.id)).ok_or_else(|| format!("{} has no project “{wanted}”.", self.name))
    }

    async fn start(&mut self, task: &DelegateTask) -> Result<ThreadId, String> {
        let project = self.project(&task.workspace)?;
        // The other machine's agents and models are its own: keep only the
        // choices that make sense there.
        let mut config = task.config.clone();
        if !self.state.providers.iter().any(|p| p.instance_id() == config.instance_id()) {
            config = ThreadConfig { mode: config.mode, access: config.access, ..Default::default() };
        }
        let start = ThreadStart { project, config, worktree: false, parent: None, title: task.title.clone(), prompt: Some(task.prompt.clone()) };
        match self.call(Command::StartThread(start)).await? {
            Reply::Thread(id) => Ok(id),
            other => Err(format!("{} answered {other:?}", self.name)),
        }
    }

    async fn timeline(&mut self, thread: ThreadId) -> Result<Vec<Item>, String> {
        match self.call(Command::ReadTimeline { id: thread, after: None, limit: 0 }).await? {
            Reply::Timeline { items, .. } => Ok(items),
            other => Err(format!("{} answered {other:?}", self.name)),
        }
    }
}

fn last_assistant(items: &[Item]) -> String {
    items
        .iter()
        .rev()
        .find_map(|i| match &i.body {
            ItemBody::Assistant { text } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

impl Delegate for LinkedMachines {
    fn run_task(&self, task: DelegateTask) -> DelegateFuture<DelegateReply> {
        let machine = self.machine(&task.machine);
        Box::pin(async move {
            let machine = machine?;
            let mut session = Session::open(&machine).await?;
            let id = session.start(&task).await?;
            // The turn starts, then ends.
            session
                .until(TURN, |s| s.threads.get(&id).is_some_and(|t| t.turns >= 1 && !t.status.is_busy() && t.queued == 0))
                .await?;
            if let Some(ThreadStatus::Failed { message }) = session.state.threads.get(&id).map(|t| t.status.clone()) {
                return Err(format!("The thread on {} failed: {message}", machine.name));
            }
            let items = session.timeline(id).await?;
            Ok(DelegateReply { machine: machine.name.clone(), thread: id.to_string(), text: last_assistant(&items) })
        })
    }

    fn start_task(&self, task: DelegateTask) -> DelegateFuture<DelegateReply> {
        let machine = self.machine(&task.machine);
        Box::pin(async move {
            let machine = machine?;
            let mut session = Session::open(&machine).await?;
            let id = session.start(&task).await?;
            Ok(DelegateReply { machine: machine.name.clone(), thread: id.to_string(), text: String::new() })
        })
    }

    fn continue_thread(&self, machine: &str, continuation: Continuation) -> DelegateFuture<DelegateReply> {
        let machine = self.machine(machine);
        Box::pin(async move {
            let machine = machine?;
            let mut session = Session::open(&machine).await?;
            match session.call(Command::Host(HostCommand::ReceiveContinuation(Box::new(continuation)))).await? {
                Reply::Thread(id) => Ok(DelegateReply { machine: machine.name.clone(), thread: id.to_string(), text: String::new() }),
                other => Err(format!("{} answered {other:?}", machine.name)),
            }
        })
    }

    fn read_thread(&self, machine: &str, thread: &str) -> DelegateFuture<LinkedThread> {
        let machine = self.machine(machine);
        let thread = thread.trim().parse::<ThreadId>().map_err(|_| format!("“{thread}” isn't a thread id."));
        Box::pin(async move {
            let (machine, id) = (machine?, thread?);
            let mut session = Session::open(&machine).await?;
            let record = session.state.threads.get(&id).cloned().ok_or_else(|| format!("{} has no such thread.", machine.name))?;
            let items = session.timeline(id).await?;
            Ok(LinkedThread { machine: machine.name.clone(), thread: record, items })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_become_urls_and_machines_are_read_by_name() {
        assert_eq!(url_of("studio.local:7878"), "ws://studio.local:7878/");
        assert_eq!(url_of("ws://10.0.0.2:7878"), "ws://10.0.0.2:7878/");
        assert_eq!(url_of("unix:/tmp/x"), "unix:/tmp/x");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("linked-machines.json"), r#"[{"name":"studio","address":"10.0.0.2:7878","token":"t","linked_ms":1}]"#).unwrap();
        let linked = LinkedMachines::new(dir.path());
        assert_eq!(linked.machine("Studio").unwrap().address, "10.0.0.2:7878");
        assert!(linked.machine("other").unwrap_err().contains("linked: studio"));
    }
}
