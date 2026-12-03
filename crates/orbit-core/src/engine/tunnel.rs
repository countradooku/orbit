//! Remote localhost tunnels, host side (see `orbit_proto::tunnel`).
//!
//! Every [`TunnelCommand::Open`] connects one TCP stream to a port on this
//! computer's loopback and runs it in its own task: bytes a client sends
//! are written to it, bytes it sends become [`Event::TunnelData`], and its
//! end becomes [`Event::TunnelClosed`]. The task reads only as far as the
//! client has acknowledged (`credit`), starting from nothing, so the event
//! queues stay bounded however fast the port writes.
//!
//! Streams end when the client closes them, the port does, or the engine
//! stops; `orbit-net`'s server also closes a connection's streams when the
//! connection goes away.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use orbit_proto::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Semaphore, mpsc as tmpsc};

use super::orchestrator::{Internal, Orchestrator, Outcome};

/// A loopback connect that takes longer than this fails.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// More open streams than this are refused (a browser opens a few per
/// page; a runaway client is stopped here).
pub(crate) const MAX_STREAMS: usize = 256;

#[derive(Default)]
pub(crate) struct TunnelState {
    streams: HashMap<StreamId, Stream>,
    next: u64,
}

struct Stream {
    /// Bytes to write to the port.
    write: tmpsc::UnboundedSender<Vec<u8>>,
    /// Bytes the client allowed the task to read ahead.
    credit: Arc<Semaphore>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Orchestrator {
    pub(crate) fn tunnel_command(&mut self, command: TunnelCommand) -> Outcome {
        match command {
            TunnelCommand::Ports => Outcome::Deferred(Box::pin(async {
                tokio::task::spawn_blocking(crate::tunnel_ports::listening)
                    .await
                    .map(|ports| Reply::Tunnel(TunnelReply::Ports(ports)))
                    .map_err(|e| format!("Couldn’t list the ports: {e}"))
            })),
            TunnelCommand::Open { port } => self.open_stream(port),
            TunnelCommand::Data { stream, data } => Outcome::Ready(match self.tunnels.streams.get(&stream) {
                Some(s) if s.write.send(data).is_ok() => Ok(Reply::Done),
                _ => Err("That tunnel is closed.".into()),
            }),
            TunnelCommand::Ack { stream, bytes } => {
                if let Some(s) = self.tunnels.streams.get(&stream) {
                    // Never past what a semaphore holds.
                    let room = Semaphore::MAX_PERMITS.saturating_sub(s.credit.available_permits());
                    s.credit.add_permits((bytes as usize).min(room));
                }
                Outcome::Ready(Ok(Reply::Done))
            }
            TunnelCommand::Close { stream } => {
                self.tunnels.streams.remove(&stream);
                Outcome::Ready(Ok(Reply::Done))
            }
        }
    }

    fn open_stream(&mut self, port: u16) -> Outcome {
        if port == 0 {
            return Outcome::Ready(Err("Port 0 isn’t a port.".into()));
        }
        if self.tunnels.streams.len() >= MAX_STREAMS {
            return Outcome::Ready(Err("Too many tunnelled connections are open on this host.".into()));
        }
        self.tunnels.next += 1;
        let stream = StreamId(self.tunnels.next);
        let (write, writes) = tmpsc::unbounded_channel();
        let credit = Arc::new(Semaphore::new(0));
        let (connected_tx, connected) = tokio::sync::oneshot::channel::<Result<(), String>>();
        let task = tokio::spawn(run_stream(stream, port, writes, credit.clone(), connected_tx, self.internal_tx.clone()));
        self.tunnels.streams.insert(stream, Stream { write, credit, task });
        Outcome::Deferred(Box::pin(async move {
            match connected.await {
                Ok(Ok(())) => Ok(Reply::Tunnel(TunnelReply::Opened { stream })),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("The tunnel closed before it connected.".into()),
            }
        }))
    }

    /// The port's side ended: tell the client, unless it closed it first.
    fn stream_ended(&mut self, stream: StreamId, error: Option<String>) {
        if self.tunnels.streams.remove(&stream).is_some() {
            self.emit(Event::TunnelClosed { stream, error });
        }
    }
}

type InternalTx = crossfire::MTx<crossfire::mpsc::List<Internal>>;

fn tell(tx: &InternalTx, f: impl FnOnce(&mut Orchestrator) + Send + 'static) {
    let _ = crossfire::BlockingTxTrait::send(tx, Internal::Run(Box::new(f)));
}

async fn connect(port: u16) -> Result<tokio::net::TcpStream, String> {
    let mut last = String::new();
    for addr in [SocketAddr::from((Ipv4Addr::LOCALHOST, port)), SocketAddr::from((Ipv6Addr::LOCALHOST, port))] {
        match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(addr)).await {
            Ok(Ok(socket)) => return Ok(socket),
            Ok(Err(e)) => last = e.to_string(),
            Err(_) => last = "timed out".into(),
        }
    }
    Err(format!("Nothing answers on port {port} of that host ({last})."))
}

async fn run_stream(
    stream: StreamId,
    port: u16,
    mut writes: tmpsc::UnboundedReceiver<Vec<u8>>,
    credit: Arc<Semaphore>,
    connected: tokio::sync::oneshot::Sender<Result<(), String>>,
    tx: InternalTx,
) {
    let socket = match connect(port).await {
        Ok(socket) => socket,
        Err(e) => {
            let _ = connected.send(Err(e));
            // Forgotten quietly: the client never had the id.
            tell(&tx, move |o| {
                o.tunnels.streams.remove(&stream);
            });
            return;
        }
    };
    let _ = socket.set_nodelay(true);
    let _ = connected.send(Ok(()));
    let (mut reader, mut writer) = socket.into_split();
    let read_tx = tx.clone();
    let read = async move {
        let mut buf = vec![0u8; TUNNEL_CHUNK];
        loop {
            // At least one byte of credit, then whatever else is there.
            let Ok(first) = credit.acquire().await else { return None };
            first.forget();
            let more = credit.available_permits().min(TUNNEL_CHUNK - 1);
            if let Ok(p) = credit.try_acquire_many(more as u32) {
                p.forget();
            }
            let granted = 1 + more;
            match reader.read(&mut buf[..granted]).await {
                Ok(0) => return None,
                Ok(n) => {
                    credit.add_permits(granted - n);
                    let data = buf[..n].to_vec();
                    tell(&read_tx, move |o| o.emit(Event::TunnelData { stream, data }));
                }
                Err(e) => return Some(e.to_string()),
            }
        }
    };
    let write = async move {
        while let Some(data) = writes.recv().await {
            if let Err(e) = writer.write_all(&data).await {
                return Some(e.to_string());
            }
        }
        // The client closed it (the sender was dropped).
        None
    };
    // Whichever side ends first ends the stream.
    let error = tokio::select! {
        e = read => e,
        e = write => e,
    };
    tell(&tx, move |o| o.stream_ended(stream, error));
}
