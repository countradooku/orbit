//! Port forwarding, client side: a remote host's localhost port served on
//! this computer's loopback (see `orbit_proto::tunnel`).
//!
//! [`Forwards::start`] listens on `127.0.0.1` (the same port number as on
//! the host when it is free, so `localhost:3000` stays `localhost:3000`
//! and cookies and allowed origins still match). Every connection to it
//! opens a stream on the host ([`TunnelCommand::Open`]) and its bytes ride
//! the host's existing connection: encrypted where the connection is, and
//! through no relay. The host's data reaches the stream through the
//! client's [`TunnelRouter`], which takes tunnel events out of the update
//! stream before a UI sees them.
//!
//! Forwards run on their own small runtime, started with the first one.
//! Stopping a forward closes its listener and its connections; a lost
//! connection to the host ends the open streams (the browser retries), and
//! the listener stays for when it is back.

use std::collections::{BTreeMap, HashMap};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use orbit_proto::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc as tmpsc;

use crate::RemoteClient;

/// What the host sent on one stream.
#[derive(Debug)]
enum Chunk {
    Data(Vec<u8>),
    Closed(Option<String>),
}

/// Hands tunnel events to the connections waiting for them. Cheap to clone.
#[derive(Clone, Default)]
pub struct TunnelRouter {
    streams: Arc<Mutex<HashMap<StreamId, tmpsc::UnboundedSender<Chunk>>>>,
}

impl TunnelRouter {
    fn register(&self, stream: StreamId) -> tmpsc::UnboundedReceiver<Chunk> {
        let (tx, rx) = tmpsc::unbounded_channel();
        self.streams.lock().unwrap().insert(stream, tx);
        rx
    }

    fn unregister(&self, stream: StreamId) {
        self.streams.lock().unwrap().remove(&stream);
    }

    /// Takes the tunnel events out of `envs` and delivers them. Events for
    /// streams this client did not open are dropped.
    pub(crate) fn route(&self, envs: &mut Vec<Envelope>) {
        if !envs.iter().any(|e| is_tunnel(&e.event)) {
            return;
        }
        let mut streams = self.streams.lock().unwrap();
        envs.retain_mut(|env| match &mut env.event {
            Event::TunnelData { stream, data } => {
                if let Some(tx) = streams.get(stream) {
                    let _ = tx.send(Chunk::Data(std::mem::take(data)));
                }
                false
            }
            Event::TunnelClosed { stream, error } => {
                if let Some(tx) = streams.remove(stream) {
                    let _ = tx.send(Chunk::Closed(error.take()));
                }
                false
            }
            _ => true,
        });
    }

    /// The connection to the host was lost: the host closed every stream.
    pub(crate) fn disconnected(&self) {
        for (_, tx) in self.streams.lock().unwrap().drain() {
            let _ = tx.send(Chunk::Closed(Some("The connection to the host was lost.".into())));
        }
    }

    #[cfg(test)]
    fn open_streams(&self) -> usize {
        self.streams.lock().unwrap().len()
    }
}

fn is_tunnel(event: &Event) -> bool {
    matches!(event, Event::TunnelData { .. } | Event::TunnelClosed { .. })
}

/// One forwarded port, as a list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardInfo {
    /// The port on the host.
    pub remote: u16,
    /// Where it is served here, on `127.0.0.1`.
    pub local: u16,
    /// Connections open through it now.
    pub connections: usize,
}

struct Forward {
    local: u16,
    connections: Arc<AtomicUsize>,
    /// The accept loop; its connections are aborted with it.
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The ports forwarded from one host. Dropping it stops them all.
pub struct Forwards {
    /// The connection new streams open on ([`Forwards::set_client`]).
    client: Arc<Mutex<RemoteClient>>,
    runtime: OnceLock<tokio::runtime::Runtime>,
    forwards: Mutex<BTreeMap<u16, Forward>>,
}

impl Forwards {
    pub fn new(client: RemoteClient) -> Self {
        Self { client: Arc::new(Mutex::new(client)), runtime: OnceLock::new(), forwards: Mutex::new(BTreeMap::new()) }
    }

    /// The host's connection was replaced (the app came back from the
    /// background, a better route): connections made from now on open
    /// their streams on `client`. The listeners stay on their ports, so a
    /// page reloads where it was; connections carried by the old client
    /// end with it.
    pub fn set_client(&self, client: RemoteClient) {
        *self.client.lock().unwrap() = client;
    }

    fn runtime(&self) -> Result<&tokio::runtime::Runtime, String> {
        if let Some(rt) = self.runtime.get() {
            return Ok(rt);
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("orbit-forward")
            .enable_all()
            .build()
            .map_err(|e| format!("Couldn’t start forwarding: {e}"))?;
        Ok(self.runtime.get_or_init(|| rt))
    }

    /// Serves the host's `remote` port here and returns the local port: the
    /// existing forward's when there is one, else `local` when given (an
    /// error when it is taken), else the same number when free, else any.
    pub fn start(&self, remote: u16, local: Option<u16>) -> Result<u16, String> {
        if remote == 0 {
            return Err("Port 0 isn’t a port.".into());
        }
        let mut forwards = self.forwards.lock().unwrap();
        if let Some(f) = forwards.get(&remote)
            && !f.task.is_finished()
        {
            return Ok(f.local);
        }
        let listener = match local {
            Some(port) => bind(port).map_err(|e| format!("Port {port} here is taken ({e})."))?,
            None => bind(remote).or_else(|_| bind(0)).map_err(|e| format!("Couldn’t listen here: {e}"))?,
        };
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let runtime = self.runtime()?;
        let listener = {
            let _guard = runtime.enter();
            tokio::net::TcpListener::from_std(listener).map_err(|e| e.to_string())?
        };
        let connections = Arc::new(AtomicUsize::new(0));
        let task = runtime.spawn(accept(listener, remote, self.client.clone(), connections.clone()));
        forwards.insert(remote, Forward { local: port, connections, task });
        Ok(port)
    }

    /// Stops forwarding `remote`; its open connections close. Whether it
    /// was forwarded.
    pub fn stop(&self, remote: u16) -> bool {
        self.forwards.lock().unwrap().remove(&remote).is_some()
    }

    /// The local port serving `remote`, when it is forwarded.
    pub fn local_port(&self, remote: u16) -> Option<u16> {
        self.forwards.lock().unwrap().get(&remote).map(|f| f.local)
    }

    /// Where a preview of this host opens `url`: a loopback address on the
    /// host becomes its forward here (started when needed), path and query
    /// kept. `None` leaves `url` as it is: not a loopback address, already
    /// one of this side's forwarded addresses, or no forward could start.
    pub fn route_url(&self, url: &str) -> Option<String> {
        let port = loopback_port(url)?;
        let forwarded_here = self.forwards.lock().unwrap().iter().any(|(&remote, f)| f.local == port && remote != port);
        if forwarded_here {
            return None;
        }
        match self.start(port, None) {
            Ok(local) => forwarded_url(url, local),
            Err(e) => {
                log::warn!("couldn’t forward port {port}: {e}");
                None
            }
        }
    }

    /// Every forward, by remote port.
    pub fn list(&self) -> Vec<ForwardInfo> {
        self.forwards
            .lock()
            .unwrap()
            .iter()
            .map(|(&remote, f)| ForwardInfo { remote, local: f.local, connections: f.connections.load(Ordering::Relaxed) })
            .collect()
    }
}

impl Drop for Forwards {
    fn drop(&mut self) {
        self.forwards.get_mut().unwrap().clear();
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

fn bind(port: u16) -> std::io::Result<std::net::TcpListener> {
    let listener = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

async fn accept(listener: tokio::net::TcpListener, remote: u16, client: Arc<Mutex<RemoteClient>>, connections: Arc<AtomicUsize>) {
    // Aborted with the accept loop: stopping a forward closes them.
    let mut open = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((socket, _)) => {
                    let client = client.lock().unwrap().clone();
                    let connections = connections.clone();
                    open.spawn(async move {
                        connections.fetch_add(1, Ordering::Relaxed);
                        if let Err(e) = carry(socket, remote, &client).await {
                            log::debug!("forwarded port {remote}: {e}");
                        }
                        connections.fetch_sub(1, Ordering::Relaxed);
                    });
                }
                Err(e) => {
                    log::warn!("forwarded port {remote} stopped accepting: {e}");
                    return;
                }
            },
            Some(_) = open.join_next(), if !open.is_empty() => {}
        }
    }
}

/// Closes the host's stream and forgets it however the connection ends
/// (also when its task is aborted).
struct StreamGuard<'a> {
    client: &'a RemoteClient,
    stream: StreamId,
    /// The host closed it already.
    ended: bool,
}

impl Drop for StreamGuard<'_> {
    fn drop(&mut self) {
        self.client.tunnels().unregister(self.stream);
        if !self.ended {
            self.client.send(Command::Tunnel(TunnelCommand::Close { stream: self.stream }));
        }
    }
}

/// Carries one local connection through a stream on the host.
async fn carry(socket: tokio::net::TcpStream, remote: u16, client: &RemoteClient) -> Result<(), String> {
    let _ = socket.set_nodelay(true);
    let stream = match client.call(Command::Tunnel(TunnelCommand::Open { port: remote })).await {
        Ok(Ok(Reply::Tunnel(TunnelReply::Opened { stream }))) => stream,
        Ok(Ok(other)) => return Err(format!("unexpected reply {other:?}")),
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err("the client closed".into()),
    };
    let mut chunks = client.tunnels().register(stream);
    let mut guard = StreamGuard { client, stream, ended: false };
    // The host reads nothing until this first grant.
    client.send(Command::Tunnel(TunnelCommand::Ack { stream, bytes: TUNNEL_WINDOW }));
    let (mut reader, mut writer) = socket.into_split();
    let mut buf = vec![0u8; TUNNEL_CHUNK];
    loop {
        tokio::select! {
            read = reader.read(&mut buf) => match read {
                Ok(0) => return Ok(()),
                Ok(n) => client.send(Command::Tunnel(TunnelCommand::Data { stream, data: buf[..n].to_vec() })),
                Err(e) => return Err(e.to_string()),
            },
            chunk = chunks.recv() => match chunk {
                Some(Chunk::Data(data)) => {
                    writer.write_all(&data).await.map_err(|e| e.to_string())?;
                    client.send(Command::Tunnel(TunnelCommand::Ack { stream, bytes: data.len() as u32 }));
                }
                Some(Chunk::Closed(error)) => {
                    guard.ended = true;
                    let _ = writer.shutdown().await;
                    return error.map_or(Ok(()), Err);
                }
                None => {
                    guard.ended = true;
                    return Ok(());
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_router_takes_only_tunnel_events_of_known_streams() {
        let router = TunnelRouter::default();
        let mut rx = router.register(StreamId(1));
        let mut envs = vec![
            Envelope { seq: 0, event: Event::TunnelData { stream: StreamId(1), data: b"a".to_vec() } },
            Envelope { seq: 5, event: Event::ThreadRemoved(ThreadId(9)) },
            Envelope { seq: 0, event: Event::TunnelData { stream: StreamId(2), data: b"other".to_vec() } },
            Envelope { seq: 0, event: Event::TunnelClosed { stream: StreamId(1), error: None } },
        ];
        router.route(&mut envs);
        assert_eq!(envs.len(), 1, "everything else still reaches the UI");
        assert!(matches!(envs[0].event, Event::ThreadRemoved(_)));
        assert!(matches!(rx.try_recv(), Ok(Chunk::Data(d)) if d == b"a"));
        assert!(matches!(rx.try_recv(), Ok(Chunk::Closed(None))));
        assert_eq!(router.open_streams(), 0, "a closed stream is forgotten");
    }

    #[test]
    fn a_lost_connection_ends_every_stream() {
        let router = TunnelRouter::default();
        let mut a = router.register(StreamId(1));
        let mut b = router.register(StreamId(2));
        router.disconnected();
        assert!(matches!(a.try_recv(), Ok(Chunk::Closed(Some(_)))));
        assert!(matches!(b.try_recv(), Ok(Chunk::Closed(Some(_)))));
        assert_eq!(router.open_streams(), 0);
    }
}
