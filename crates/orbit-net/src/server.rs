//! The `orbitd` server: the Orbit protocol over WebSockets and over the
//! local transport ([`crate::transport`]).
//!
//! One binary frame per message, wincode payloads (see `orbit_proto::link`),
//! WebSocket subprotocol `orbit.v1`. The first frame must be a `Hello`
//! carrying the host's token, or a JSON control request (see
//! [`crate::host`]); anything else closes the connection. Events are
//! coalesced into frames of up to [`MAX_BATCH`](crate::MAX_BATCH) envelopes,
//! so streaming costs one frame per burst instead of one per token.
//!
//! The host's own commands (`Command::Host`: attach a window, hold, restart)
//! are answered here from a [`HostControl`]; the rest go to the engine.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use crossfire::mpsc;
use orbit_core::EngineHandle;
use orbit_proto::link::ServerEncoder;
use orbit_proto::*;
use sockudo_ws::server::WebSocketServer;
use sockudo_ws::{Config, Http1, Message};
use tokio::net::TcpListener;

use crate::host::{ControlError, ControlRequest, HostControl, HostStatus, is_control};
use crate::share::{PairChallenge, PairResult, Share};
use crate::transport::{FrameReader, FrameWriter, LocalListener};

/// Who may connect: holders of the host's token (loopback, the local
/// transport, `orbitd --listen`), or paired devices (a shared host's
/// network listener, see [`crate::share`]).
#[derive(Clone)]
enum Auth {
    Token(String),
    Devices(Arc<Share>),
}

pub struct ServerOptions {
    pub listen: SocketAddr,
    /// Clients must present this token in `Hello`.
    pub token: String,
}

/// Accepts connections until the listener fails.
pub async fn serve(engine: EngineHandle, options: ServerOptions) -> std::io::Result<()> {
    let listener = TcpListener::bind(options.listen).await?;
    serve_on(engine, listener, options.token).await
}

pub async fn serve_on(engine: EngineHandle, listener: TcpListener, token: String) -> std::io::Result<()> {
    serve_ws(engine, listener, token, None).await
}

/// WebSockets on `listener`; host commands answered from `control`.
pub async fn serve_ws(
    engine: EngineHandle,
    listener: TcpListener,
    token: String,
    control: Option<Arc<HostControl>>,
) -> std::io::Result<()> {
    serve_ws_as(engine, listener, Auth::Token(token), control).await
}

/// A shared host's network listener: paired devices and pairing requests
/// only.
pub async fn serve_shared(
    engine: EngineHandle,
    listener: TcpListener,
    share: Arc<Share>,
    control: Arc<HostControl>,
) -> std::io::Result<()> {
    serve_ws_as(engine, listener, Auth::Devices(share), Some(control)).await
}

async fn serve_ws_as(
    engine: EngineHandle,
    listener: TcpListener,
    auth: Auth,
    control: Option<Arc<HostControl>>,
) -> std::io::Result<()> {
    let config = Config::builder()
        .max_payload_length(64 * 1024 * 1024)
        .ping_interval(20)
        .pong_timeout(10)
        .build();
    let server = WebSocketServer::<Http1>::new(config)
        .protocols([WS_SUBPROTOCOL])
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    log::info!("orbitd listening on {}", listener.local_addr()?);
    loop {
        let (stream, peer) = listener.accept().await?;
        let _ = stream.set_nodelay(true);
        let server = server.clone();
        let engine = engine.clone();
        let auth = auth.clone();
        let control = control.clone();
        tokio::spawn(async move {
            match server.accept(stream).await {
                Ok((ws, _)) => {
                    let (reader, writer) = ws.split();
                    let (reader, writer) = (WsRx(reader), WsTx(writer));
                    let result = match &auth {
                        Auth::Devices(share) => shared_connection(reader, writer, engine, share.clone(), control, peer.to_string()).await,
                        Auth::Token(_) => connection(reader, writer, engine, &auth, control, peer.to_string(), &[]).await,
                    };
                    if let Err(err) = result {
                        log::info!("{peer}: {err}");
                    }
                }
                Err(err) => log::info!("{peer}: handshake failed: {err}"),
            }
        });
    }
}

/// The local transport (named pipe or Unix socket) on `listener`.
pub async fn serve_local(
    engine: EngineHandle,
    mut listener: LocalListener,
    token: String,
    control: Option<Arc<HostControl>>,
) -> std::io::Result<()> {
    loop {
        let (reader, writer) = listener.accept().await?;
        let engine = engine.clone();
        let auth = Auth::Token(token.clone());
        let control = control.clone();
        tokio::spawn(async move {
            if let Err(err) = connection(LocalRx(reader), LocalTx(writer), engine, &auth, control, "local".into(), &[]).await {
                log::info!("local client: {err}");
            }
        });
    }
}

// ── Transports ───────────────────────────────────────────────────────────

/// The receiving half of a connection: binary frames until it closes.
trait LinkRx: Send + 'static {
    /// `None` when the peer closed.
    fn recv(&mut self) -> impl Future<Output = Option<Result<Bytes, String>>> + Send;
}

trait LinkTx: Send + 'static {
    fn send(&mut self, frame: Vec<u8>) -> impl Future<Output = Result<(), String>> + Send;
    fn close(&mut self) -> impl Future<Output = ()> + Send;
}

struct WsRx<S>(sockudo_ws::SplitReader<S>);
struct WsTx<S>(sockudo_ws::SplitWriter<S>);

impl<S> LinkRx for WsRx<S>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    async fn recv(&mut self) -> Option<Result<Bytes, String>> {
        loop {
            match self.0.next().await {
                Some(Ok(Message::Binary(data))) => return Some(Ok(data)),
                Some(Ok(Message::Close(_))) | None => return None,
                Some(Ok(_)) => continue,
                Some(Err(e)) => return Some(Err(e.to_string())),
            }
        }
    }
}

impl<S> LinkTx for WsTx<S>
where
    S: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    async fn send(&mut self, frame: Vec<u8>) -> Result<(), String> {
        self.0.send(Message::Binary(Bytes::from(frame))).await.map_err(|e| e.to_string())
    }

    async fn close(&mut self) {
        let _ = self.0.close(1000, "bye").await;
    }
}

struct LocalRx(FrameReader);
struct LocalTx(FrameWriter);

impl LinkRx for LocalRx {
    async fn recv(&mut self) -> Option<Result<Bytes, String>> {
        self.0.next().await.map_err(|e| e.to_string()).transpose()
    }
}

impl LinkTx for LocalTx {
    async fn send(&mut self, frame: Vec<u8>) -> Result<(), String> {
        self.0.send(&frame).await.map_err(|e| e.to_string())
    }

    async fn close(&mut self) {
        self.0.close().await;
    }
}

/// The receiving half of an encrypted link ([`crate::noise`]).
struct NoiseRx<R>(R, crate::noise::RecvHalf);
struct NoiseTx<T>(T, crate::noise::SendHalf);

impl<R: LinkRx> LinkRx for NoiseRx<R> {
    async fn recv(&mut self) -> Option<Result<Bytes, String>> {
        Some(match self.0.recv().await? {
            Ok(data) => self.1.open(&data).map(Bytes::from),
            Err(e) => Err(e),
        })
    }
}

impl<T: LinkTx> LinkTx for NoiseTx<T> {
    async fn send(&mut self, frame: Vec<u8>) -> Result<(), String> {
        let sealed = self.1.seal(&frame)?;
        self.0.send(sealed).await
    }

    async fn close(&mut self) {
        self.0.close().await;
    }
}

/// How long a client has for its part of the encrypted handshake.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// A connection to a shared host's network listener: the encrypted
/// handshake first, then paired devices and pairing requests inside it. A
/// client from before encryption is told to update.
async fn shared_connection(
    mut reader: impl LinkRx,
    mut writer: impl LinkTx,
    engine: EngineHandle,
    share: Arc<Share>,
    control: Option<Arc<HostControl>>,
    peer: String,
) -> Result<(), String> {
    use crate::noise::Responder;
    let first = match tokio::time::timeout(HANDSHAKE_TIMEOUT, reader.recv()).await {
        Ok(Some(Ok(data))) => data,
        Ok(Some(Err(e))) => return Err(e),
        Ok(None) => return Ok(()),
        Err(_) => return Err("no handshake".into()),
    };
    if !Responder::is_handshake(&first) {
        let reason = crate::share::UPDATE_TO_CONNECT.to_owned();
        let refusal = if is_control(&first) {
            json(&PairChallenge { error: reason, ..Default::default() })
        } else {
            ServerEncoder::new().message(&ServerMsg::Goodbye { reason })
        };
        let _ = writer.send(refusal).await;
        writer.close().await;
        return Err("a client without encryption".into());
    }
    let (responder, second) = Responder::answer(share.key(), &first)?;
    writer.send(second).await?;
    let third = match tokio::time::timeout(HANDSHAKE_TIMEOUT, reader.recv()).await {
        Ok(Some(Ok(data))) => data,
        Ok(Some(Err(e))) => return Err(e),
        Ok(None) => return Ok(()),
        Err(_) => return Err("the handshake stalled".into()),
    };
    let established = responder.finish(&third)?;
    let channel = established.handshake_hash;
    let auth = Auth::Devices(share);
    connection(NoiseRx(reader, established.recv), NoiseTx(writer, established.send), engine, &auth, control, peer, &channel).await
}

// ── A connection ─────────────────────────────────────────────────────────

/// Constant-time comparison, so the token cannot be guessed byte by byte
/// from response timing.
fn same_token(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn connection(
    mut reader: impl LinkRx,
    mut writer: impl LinkTx,
    engine: EngineHandle,
    auth: &Auth,
    control: Option<Arc<HostControl>>,
    peer: String,
    // The encrypted link's handshake hash, which pairing digits bind.
    channel: &[u8],
) -> Result<(), String> {
    // Frames for this link: hot messages skip the big enums (see `link`).
    let mut link = ServerEncoder::new();

    // Handshake.
    let first = match reader.recv().await {
        Some(Ok(data)) => data,
        Some(Err(e)) => return Err(e),
        None => return Ok(()),
    };
    if is_control(&first) {
        match auth {
            Auth::Devices(share) => pair_request(&first, share, &peer, channel, &mut reader, &mut writer).await?,
            Auth::Token(token) => {
                let (reply, restart) = control_request(&first, &engine, token, control.as_ref()).await;
                let _ = writer.send(reply).await;
                writer.close().await;
                // Only now: a restart can stop the host at once, and the
                // client must have its answer first.
                if let (Some(when), Some(control)) = (restart, &control) {
                    control.request_restart(when);
                }
                return Ok(());
            }
        }
        writer.close().await;
        return Ok(());
    }
    let hello = decode::<ClientMsg>(&first).map_err(|e| e.to_string())?;
    let ClientMsg::Hello { version, token: presented, epoch, since } = hello else {
        return Err("first message was not Hello".into());
    };
    if version != PROTOCOL_VERSION {
        let reason = format!("This host speaks protocol {PROTOCOL_VERSION}; update Orbit to connect.");
        let _ = writer.send(link.message(&ServerMsg::Goodbye { reason })).await;
        return Err("protocol mismatch".into());
    }
    // A paired device's connection, closed when it is revoked.
    let device = match auth {
        Auth::Token(token) => {
            if !same_token(&presented, token) {
                let _ = writer.send(link.message(&ServerMsg::Goodbye { reason: "The access token is wrong.".into() })).await;
                return Err("bad token".into());
            }
            None
        }
        Auth::Devices(share) => match share.admit(&presented) {
            Some(guard) => Some(guard),
            None => {
                let reason = crate::share::NOT_PAIRED.into();
                let _ = writer.send(link.message(&ServerMsg::Goodbye { reason })).await;
                return Err("unknown device".into());
            }
        },
    };
    let from_device = device.is_some();
    let device_id = device.as_ref().map(|d| d.device().to_owned());
    let mut revoked = device.as_ref().map(|d| d.revoked.clone());
    // A device may be let read and triage only; when that changes, it
    // reconnects to hear so.
    let mut access = device.as_ref().map(|d| d.read_only.clone());
    let read_only = access.as_mut().is_some_and(|a| *a.borrow_and_update());
    let sub = engine.subscribe(epoch, since).await.map_err(|_| "engine stopped")?;
    let welcome = ServerMsg::Welcome { version: PROTOCOL_VERSION, snapshot: sub.snapshot.map(Box::new), read_only };
    writer.send(link.message(&welcome)).await?;
    if !sub.replay.is_empty() {
        for chunk in sub.replay.chunks(crate::MAX_BATCH) {
            for bytes in link.events(chunk.to_vec()) {
                writer.send(bytes).await?;
            }
        }
    }

    // Replies are produced by spawned tasks and written by the writer loop,
    // with a restart to request once the reply is written.
    let (reply_tx, reply_rx) = mpsc::unbounded_async::<(ServerMsg, Option<RestartWhen>)>();
    let events = sub.events;
    let restarts = control.clone();
    // Tunnelled streams this connection opened: closed when it ends, so a
    // client that went away leaves no socket open on the host.
    // `None` once it ended.
    let streams: Arc<std::sync::Mutex<Option<std::collections::HashSet<StreamId>>>> =
        Arc::new(std::sync::Mutex::new(Some(Default::default())));
    let reader_task = {
        let engine = engine.clone();
        let streams = streams.clone();
        tokio::spawn(async move {
            // The reader decodes calls with its own reused buffers.
            let mut calls = ServerEncoder::new();
            // An attached window, released when the connection ends.
            let mut window = None;
            while let Some(Ok(data)) = reader.recv().await {
                let Ok(ClientMsg::Call { id, command }) = calls.client(&data) else { continue };
                let tx = reply_tx.clone();
                if read_only && !command.allowed_read_only() {
                    let result = Err(READ_ONLY_REFUSAL.to_owned());
                    let _ = crossfire::BlockingTxTrait::send(&tx, (ServerMsg::Reply { id, result }, None));
                    continue;
                }
                if let (Some(control), Command::Host(host)) = (&control, &command) {
                    let answered = match host {
                        // Sharing is managed at the computer itself.
                        HostCommand::Share(_) if from_device => Some(Err("Sharing is managed on that computer itself.".into())),
                        // So are the host's processes.
                        HostCommand::Signal { .. } if from_device => {
                            Some(Err("Processes are stopped on that computer itself.".into()))
                        }
                        // Guests are let in, and Tailscale set up, at the computer itself.
                        HostCommand::Guest(GuestCommand::Create { .. }) | HostCommand::Tailscale(TailscaleCommand::Serve { .. }) if from_device => {
                            Some(Err("That is done on that computer itself.".into()))
                        }
                        // Machines are linked at the computer itself.
                        HostCommand::Link { .. } if from_device => Some(Err("Machines are linked on that computer itself.".into())),
                        // Outside agents are signed in at the computer itself.
                        HostCommand::Outside(OutsideCommand::Grant { .. }) if from_device => {
                            Some(Err("Outside agents are signed in on that computer itself.".into()))
                        }
                        HostCommand::Share(share) => Some(match control.share() {
                            Some(sharing) => sharing.command(share.clone()).map(|s| Reply::Host(HostReply::Share(Box::new(s)))),
                            None => Err("This host doesn’t share.".into()),
                        }),
                        HostCommand::Push(push) => Some(match control.share() {
                            Some(sharing) => {
                                let asking = device_id.as_ref().map(|id| (id.clone(), sharing.paired_name(id)));
                                let asking = asking.as_ref().map(|(id, name)| (id.as_str(), name.as_str()));
                                sharing.push().command(asking, push.clone()).map(|s| Reply::Host(HostReply::Push(s)))
                            }
                            None => Err("This host doesn’t publish agent activity.".into()),
                        }),
                        HostCommand::AttachUi => {
                            window.get_or_insert_with(|| control.attach_window());
                            Some(Ok(Reply::Done))
                        }
                        HostCommand::Hold { ms } => {
                            control.hold(*ms);
                            Some(Ok(Reply::Done))
                        }
                        HostCommand::Restart { when } => {
                            // Requested by the writer once this reply is
                            // out: the host may stop right away, and the
                            // client would lose its answer.
                            let reply = ServerMsg::Reply { id, result: Ok(Reply::Done) };
                            let _ = crossfire::BlockingTxTrait::send(&tx, (reply, Some(*when)));
                            continue;
                        }
                        HostCommand::Activity => {
                            let control = control.clone();
                            let reply = engine.call(command);
                            tokio::spawn(async move {
                                let result = match reply.await {
                                    Ok(Ok(Reply::Host(HostReply::Activity(activity)))) => {
                                        Ok(Reply::Host(HostReply::Activity(fill_host(activity, &control))))
                                    }
                                    Ok(other) => other,
                                    Err(_) => Err("The host is shutting down.".into()),
                                };
                                let _ = crossfire::BlockingTxTrait::send(&tx, (ServerMsg::Reply { id, result }, None));
                            });
                            continue;
                        }
                        _ => None,
                    };
                    if let Some(result) = answered {
                        let _ = crossfire::BlockingTxTrait::send(&tx, (ServerMsg::Reply { id, result }, None));
                        continue;
                    }
                }
                let opening = matches!(command, Command::Tunnel(TunnelCommand::Open { .. }));
                if let Command::Tunnel(TunnelCommand::Close { stream }) = &command
                    && let Some(open) = streams.lock().unwrap().as_mut()
                {
                    open.remove(stream);
                }
                let reply = engine.call(command);
                let streams = streams.clone();
                let engine = engine.clone();
                tokio::spawn(async move {
                    let result = reply.await.unwrap_or_else(|_| Err("The host is shutting down.".into()));
                    if let (true, Ok(Reply::Tunnel(TunnelReply::Opened { stream }))) = (opening, &result) {
                        match streams.lock().unwrap().as_mut() {
                            Some(open) => {
                                open.insert(*stream);
                            }
                            // The connection ended meanwhile.
                            None => engine.send(Command::Tunnel(TunnelCommand::Close { stream: *stream })),
                        }
                    }
                    let _ = crossfire::BlockingTxTrait::send(&tx, (ServerMsg::Reply { id, result }, None));
                });
            }
        })
    };

    let result = loop {
        tokio::select! {
            _ = access_changed(&mut access) => {
                let _ = writer.send(link.message(&ServerMsg::Goodbye { reason: "resync".into() })).await;
                break Ok(());
            }
            _ = revoked_or_never(&mut revoked) => {
                let reason = "This device’s access was removed on that computer.".into();
                let _ = writer.send(link.message(&ServerMsg::Goodbye { reason })).await;
                break Ok(());
            }
            reply = reply_rx.recv() => match reply {
                Ok((msg, restart)) => {
                    // The engine emits a command's events before it replies,
                    // so they are queued by now: send them first. A client
                    // that reads its state after a reply then sees what the
                    // command did (the two queues would otherwise race).
                    let mut frames = Vec::new();
                    let mut batch = Vec::new();
                    while let Ok(env) = events.try_recv() {
                        batch.push(env);
                        if batch.len() == crate::MAX_BATCH {
                            frames.extend(link.events(std::mem::take(&mut batch)));
                        }
                    }
                    if !batch.is_empty() {
                        frames.extend(link.events(batch));
                    }
                    frames.push(link.message(&msg));
                    let mut failed = None;
                    for bytes in frames {
                        if let Err(e) = writer.send(bytes).await {
                            failed = Some(e);
                            break;
                        }
                    }
                    // Asked for even when the client is gone meanwhile.
                    if let (Some(when), Some(control)) = (restart, &restarts) {
                        control.request_restart(when);
                    }
                    if let Some(e) = failed {
                        break Err(e);
                    }
                }
                Err(_) => break Ok(()),
            },
            env = events.recv() => match env {
                Ok(first) => {
                    let mut batch = Vec::with_capacity(32);
                    batch.push(first);
                    while batch.len() < crate::MAX_BATCH {
                        match events.try_recv() {
                            Ok(env) => batch.push(env),
                            Err(_) => break,
                        }
                    }
                    let mut failed = None;
                    for bytes in link.events(batch) {
                        if let Err(e) = writer.send(bytes).await {
                            failed = Some(e);
                            break;
                        }
                    }
                    if let Some(e) = failed {
                        break Err(e);
                    }
                }
                Err(_) => {
                    // The engine dropped this subscriber because it fell
                    // behind; the client reconnects and replays from its seq.
                    let _ = writer.send(link.message(&ServerMsg::Goodbye { reason: "resync".into() })).await;
                    break Ok(());
                }
            },
        }
        if reader_task.is_finished() {
            break Ok(());
        }
    };
    reader_task.abort();
    // A stream whose reply comes later is closed by its reply's task.
    for stream in streams.lock().unwrap().take().unwrap_or_default() {
        engine.send(Command::Tunnel(TunnelCommand::Close { stream }));
    }
    // A restart the client asked for just before it left still happens.
    while let Ok((_, restart)) = reply_rx.try_recv() {
        if let (Some(when), Some(control)) = (restart, &restarts) {
            control.request_restart(when);
        }
    }
    writer.close().await;
    drop(device);
    result
}

/// Resolves once a paired device's access changes; never for a token
/// client.
async fn access_changed(access: &mut Option<tokio::sync::watch::Receiver<bool>>) {
    match access {
        Some(rx) => {
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
        None => std::future::pending().await,
    }
}

/// Resolves once a paired device is revoked; never for a token client.
async fn revoked_or_never(revoked: &mut Option<tokio::sync::watch::Receiver<bool>>) {
    match revoked {
        Some(rx) => {
            while !*rx.borrow_and_update() {
                if rx.changed().await.is_err() {
                    return;
                }
            }
        }
        None => std::future::pending().await,
    }
}

/// A device pairing with a shared host: the challenge now, the token once
/// the user here allowed it (see [`crate::share`]).
async fn pair_request(
    first: &[u8],
    share: &Arc<Share>,
    peer: &str,
    channel: &[u8],
    reader: &mut impl LinkRx,
    writer: &mut impl LinkTx,
) -> Result<(), String> {
    let request: ControlRequest = serde_json::from_slice(first).map_err(|e| e.to_string())?;
    if request.op == "unpair" {
        // A paired device leaving: its token proves which one.
        let result = match share.unpair(&request.token) {
            Some(device) => PairResult { device, ..Default::default() },
            None => PairResult { error: crate::share::NOT_PAIRED.into(), ..Default::default() },
        };
        return writer.send(json(&result)).await;
    }
    if request.op != "pair" {
        let refused = PairChallenge { error: "Only pairing is open on this address.".into(), ..Default::default() };
        return writer.send(json(&refused)).await;
    }
    let (challenge, id, decision) = match share.begin_pair(&request.code, &request.device, &request.nonce, channel, peer.to_owned()) {
        Ok(started) => started,
        Err(error) => return writer.send(json(&PairChallenge { error, ..Default::default() })).await,
    };
    writer.send(json(&challenge)).await?;
    let decided = tokio::select! {
        decided = decision => Some(decided.unwrap_or(false)),
        // The device gave up (closed, or sent something else).
        _ = reader.recv() => None,
        _ = tokio::time::sleep(crate::share::DECIDE_TIMEOUT) => Some(false),
    };
    match decided {
        Some(true) => {
            let result = share.finish_pair(id, &request.device)?;
            writer.send(json(&result)).await
        }
        Some(false) => {
            share.drop_request(id);
            let declined = PairResult { error: "The other computer didn’t allow this device.".into(), ..Default::default() };
            writer.send(json(&declined)).await
        }
        None => {
            share.drop_request(id);
            Ok(())
        }
    }
}

/// A pairing frame.
fn json<T: serde::Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_default()
}

/// The engine's activity with the host process's own facts.
fn fill_host(mut activity: HostActivity, control: &HostControl) -> HostActivity {
    activity.pid = std::process::id();
    activity.version = env!("CARGO_PKG_VERSION").to_owned();
    activity.protocol = PROTOCOL_VERSION;
    activity.started_ms = control.started_ms();
    activity.windows = control.windows();
    activity.restart_pending = control.restart().is_some();
    activity
}

/// Answers a JSON control request (see [`crate::host`]): the reply, and
/// the restart it asks for, which the caller requests once the reply is
/// written (the host may stop at once).
async fn control_request(
    frame: &[u8],
    engine: &EngineHandle,
    token: &str,
    control: Option<&Arc<HostControl>>,
) -> (Vec<u8>, Option<RestartWhen>) {
    let error = |message: &str| (serde_json::to_vec(&ControlError { error: message.to_owned() }).unwrap_or_default(), None);
    let Ok(request) = serde_json::from_slice::<ControlRequest>(frame) else { return error("bad request") };
    if !same_token(&request.token, token) {
        return error("The access token is wrong.");
    }
    let Some(control) = control else { return error("This engine runs inside the app: there is no host to control.") };
    let restart = match request.op.as_str() {
        "status" => None,
        "restart" => Some(request.restart_when()),
        _ => return error("unknown request"),
    };
    let activity = match engine.call(Command::Host(HostCommand::Activity)).await {
        Ok(Ok(Reply::Host(HostReply::Activity(activity)))) => activity,
        _ => HostActivity::default(),
    };
    let mut status = HostStatus::from_activity(&fill_host(activity, control));
    status.restart_pending |= restart.is_some();
    (serde_json::to_vec(&status).unwrap_or_default(), restart)
}
