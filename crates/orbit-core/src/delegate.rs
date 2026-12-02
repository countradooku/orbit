//! Work handed to another machine: the engine's side of linked
//! environments.
//!
//! The engine doesn't speak the network protocol itself (that is
//! `orbit-net`, which depends on this crate). Whoever runs the engine (the
//! desktop app, `orbitd`) installs a [`Delegate`] with
//! [`crate::engine::Engine::set_delegate`]; it reaches the machines the user
//! linked (`linked-machines.json`, see `engine/agent_tools.rs`) and runs
//! threads there. Without one, work for another machine fails with a clear
//! message.

use std::future::Future;
use std::pin::Pin;

use orbit_proto::{Continuation, Item, Thread, ThreadConfig};

/// A task for a linked machine: a new thread there, sent `prompt`.
#[derive(Clone, Debug, PartialEq)]
pub struct DelegateTask {
    /// The linked machine's name.
    pub machine: String,
    /// A project there (its path or name); empty: none.
    pub workspace: String,
    pub title: String,
    pub prompt: String,
    pub config: ThreadConfig,
}

/// How a delegated task ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DelegateReply {
    pub machine: String,
    /// The thread's id on that machine.
    pub thread: String,
    /// The agent's last message.
    pub text: String,
}

/// Another machine's thread, read for a read-only view here.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkedThread {
    pub machine: String,
    pub thread: Thread,
    pub items: Vec<Item>,
}

pub type DelegateFuture<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send>>;

/// Reaches linked machines.
pub trait Delegate: Send + Sync {
    /// Starts a thread on the machine and waits for its turn to end.
    fn run_task(&self, task: DelegateTask) -> DelegateFuture<DelegateReply>;
    /// Starts a thread on the machine and returns at once with its id.
    fn start_task(&self, task: DelegateTask) -> DelegateFuture<DelegateReply>;
    /// Reads one of the machine's threads with its timeline.
    fn read_thread(&self, machine: &str, thread: &str) -> DelegateFuture<LinkedThread>;
    /// Hands a thread over to the machine
    /// ([`orbit_proto::HostCommand::ReceiveContinuation`]); `thread` in the
    /// reply is the new thread there.
    fn continue_thread(&self, machine: &str, continuation: Continuation) -> DelegateFuture<DelegateReply> {
        let _ = continuation;
        let machine = machine.to_owned();
        Box::pin(async move { Err(format!("Threads can't continue on {machine} from here.")) })
    }
}
