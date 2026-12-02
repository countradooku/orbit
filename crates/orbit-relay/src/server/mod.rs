//! The relay server: plain HTTP/1.1 (put it behind a TLS proxy such as
//! Caddy, or on a Tailscale Funnel; see `docs/RELAY.md`), with the routes
//! listed in [`crate::api`].

pub mod config;
pub mod push;
pub mod store;

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot};

pub use config::Config;

use crate::api::{self, Ack, BoxSpec, Health, Inbox, PushRequest};
use crate::seal::{b64, sha256_hex};

/// Longest a host's inbox request waits for something.
const MAX_WAIT: Duration = Duration::from_secs(55);
/// A host's guest-link connection waits this long for a guest.
const TUNNEL_WAIT: Duration = Duration::from_secs(15 * 60);
/// Waiting connections a host may keep per guest link.
const TUNNEL_SLOTS: usize = 8;
/// Largest JSON body from a host.
const JSON_MAX: usize = 64 * 1024;

type Body = Full<Bytes>;

pub struct Relay {
    hosts: HashSet<String>,
    store: Mutex<store::Store>,
    /// Woken on every delivery, for the long polls.
    arrived: Notify,
    pushers: push::Pushers,
    /// Guest link id → the host's connections waiting for a guest.
    tunnels: Mutex<HashMap<String, Vec<oneshot::Sender<hyper::upgrade::Upgraded>>>>,
}

impl Relay {
    pub fn new(config: &Config) -> Result<Arc<Self>, String> {
        config.validate()?;
        let store = store::Store::open(&config.data, config.max_held, config.hold_days * 24 * 3600 * 1000)
            .map_err(|e| format!("couldn't open {}: {e}", config.data.display()))?;
        let pushers = push::Pushers::new(config.apns.as_ref(), config.fcm.as_ref(), config.unifiedpush)?;
        Ok(Arc::new(Self {
            hosts: config.hosts.iter().map(|h| h.token_sha256.to_ascii_lowercase()).collect(),
            store: Mutex::new(store),
            arrived: Notify::new(),
            pushers,
            tunnels: Mutex::new(HashMap::new()),
        }))
    }

    /// Serves until `stop` resolves.
    pub async fn serve(self: Arc<Self>, listener: TcpListener, stop: impl std::future::Future<Output = ()>) {
        tokio::pin!(stop);
        loop {
            let (stream, peer) = tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok(pair) => pair,
                    Err(err) => {
                        log::warn!("accept: {err}");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                },
                () = &mut stop => break,
            };
            let relay = self.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req| {
                    let relay = relay.clone();
                    async move { Ok::<_, Infallible>(relay.handle(req).await) }
                });
                let conn = hyper::server::conn::http1::Builder::new()
                    .header_read_timeout(Duration::from_secs(20))
                    .timer(hyper_util::rt::TokioTimer::new())
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades();
                if let Err(err) = conn.await {
                    log::debug!("{peer}: {err}");
                }
            });
        }
    }

    fn store(&self) -> std::sync::MutexGuard<'_, store::Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The host a request's bearer token belongs to (its digest).
    fn host_of(&self, req: &Request<Incoming>) -> Option<String> {
        let header = req.headers().get(hyper::header::AUTHORIZATION)?.to_str().ok()?;
        let token = header.strip_prefix("Bearer ").or_else(|| header.strip_prefix("bearer "))?.trim();
        let digest = sha256_hex(token.as_bytes());
        self.hosts.contains(&digest).then_some(digest)
    }

    async fn handle(self: Arc<Self>, req: Request<Incoming>) -> Response<Body> {
        let path = req.uri().path().trim_matches('/').to_owned();
        let segments: Vec<&str> = path.split('/').collect();
        let method = req.method().clone();
        match (&method, segments.as_slice()) {
            (&Method::GET, ["v1", "health"]) => {
                json(StatusCode::OK, &Health { ok: true, version: env!("CARGO_PKG_VERSION").into(), services: self.pushers.services() })
            }
            (&Method::POST, ["v1", "push"]) => {
                let Some(_host) = self.host_of(&req) else { return unauthorized() };
                let request: PushRequest = match read_json(req).await {
                    Ok(r) => r,
                    Err(resp) => return *resp,
                };
                let result = self.pushers.push(&request).await;
                if !result.ok {
                    log::info!("push to {} failed: {}", request.to.service(), result.error);
                }
                json(StatusCode::OK, &result)
            }
            (&Method::PUT, ["v1", "boxes", id]) if valid_id(id) => {
                let Some(host) = self.host_of(&req) else { return unauthorized() };
                let id = (*id).to_owned();
                let spec: BoxSpec = match read_json(req).await {
                    Ok(s) => s,
                    Err(resp) => return *resp,
                };
                if self.store().open_box(&id, &host, spec, now_ms()) {
                    empty(StatusCode::NO_CONTENT)
                } else {
                    text(StatusCode::CONFLICT, "That box belongs to another host.")
                }
            }
            (&Method::DELETE, ["v1", "boxes", id]) => {
                let Some(host) = self.host_of(&req) else { return unauthorized() };
                if self.store().close_box(id, &host) { empty(StatusCode::NO_CONTENT) } else { text(StatusCode::NOT_FOUND, "No such box.") }
            }
            (&Method::POST, ["v1", "drop", id]) => {
                let id = (*id).to_owned();
                let headers: Vec<(String, String)> = req
                    .headers()
                    .iter()
                    .filter(|(name, _)| api::kept_header(name.as_str()))
                    .filter_map(|(name, value)| Some((name.as_str().to_ascii_lowercase(), value.to_str().ok()?.to_owned())))
                    .collect();
                let body = match Limited::new(req.into_body(), api::DROP_MAX).collect().await {
                    Ok(body) => body.to_bytes(),
                    Err(_) => return text(StatusCode::PAYLOAD_TOO_LARGE, "Too large."),
                };
                let result = self.store().drop_into(&id, headers, b64(&body), now_ms());
                match result {
                    Ok(_) => {
                        self.arrived.notify_waiters();
                        empty(StatusCode::ACCEPTED)
                    }
                    Err(store::DropError::Unknown) => text(StatusCode::NOT_FOUND, "No such box."),
                    Err(store::DropError::Full) => {
                        let mut resp = text(StatusCode::SERVICE_UNAVAILABLE, "The host's queue is full; try again later.");
                        resp.headers_mut().insert(hyper::header::RETRY_AFTER, hyper::header::HeaderValue::from_static("300"));
                        resp
                    }
                }
            }
            (&Method::GET, ["v1", "inbox"]) => {
                let Some(host) = self.host_of(&req) else { return unauthorized() };
                let wait = query(&req, "wait").and_then(|w| w.parse::<u64>().ok()).map(Duration::from_secs).unwrap_or_default().min(MAX_WAIT);
                let kind = query(&req, "kind").and_then(|k| api::BoxKind::parse(&k));
                json(StatusCode::OK, &Inbox { items: self.inbox(&host, kind, wait).await })
            }
            (&Method::POST, ["v1", "inbox", "ack"]) => {
                let Some(host) = self.host_of(&req) else { return unauthorized() };
                let ack: Ack = match read_json(req).await {
                    Ok(a) => a,
                    Err(resp) => return *resp,
                };
                self.store().ack(&host, &ack.ids);
                empty(StatusCode::NO_CONTENT)
            }
            (&Method::GET, ["v1", "tunnel", id]) if valid_id(id) => {
                let id = (*id).to_owned();
                self.tunnel(req, id)
            }
            _ => text(StatusCode::NOT_FOUND, "Not found."),
        }
    }

    async fn inbox(&self, host: &str, kind: Option<api::BoxKind>, wait: Duration) -> Vec<api::InboxItem> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            // Listen before looking, so a delivery in between still wakes us.
            let arrived = self.arrived.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            let items = self.store().inbox(host, kind, now_ms());
            if !items.is_empty() || tokio::time::Instant::now() >= deadline {
                return items;
            }
            if tokio::time::timeout_at(deadline, arrived).await.is_err() {
                return self.store().inbox(host, kind, now_ms());
            }
        }
    }

    /// Joins a host's waiting connection with a guest's into one stream.
    fn tunnel(self: Arc<Self>, mut req: Request<Incoming>, id: String) -> Response<Body> {
        let upgrade = req.headers().get(hyper::header::UPGRADE).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if !upgrade.eq_ignore_ascii_case(api::TUNNEL_PROTOCOL) {
            return text(StatusCode::BAD_REQUEST, "Upgrade: orbit-tunnel expected.");
        }
        let as_host = query(&req, "role").as_deref() == Some("host");
        if as_host {
            let Some(host) = self.host_of(&req) else { return unauthorized() };
            if !self.store().claim_tunnel(&id, &host) {
                return text(StatusCode::CONFLICT, "That link belongs to another host.");
            }
            let (tx, rx) = oneshot::channel();
            {
                let mut tunnels = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
                let slots = tunnels.entry(id.clone()).or_default();
                slots.retain(|s| !s.is_closed());
                if slots.len() >= TUNNEL_SLOTS {
                    return text(StatusCode::TOO_MANY_REQUESTS, "Too many waiting connections for this link.");
                }
                slots.push(tx);
            }
            let on_upgrade = hyper::upgrade::on(&mut req);
            tokio::spawn(async move {
                let Ok(host_io) = on_upgrade.await else { return };
                let guest = match tokio::time::timeout(TUNNEL_WAIT, rx).await {
                    Ok(Ok(guest)) => guest,
                    _ => return,
                };
                let mut host_io = TokioIo::new(host_io);
                let mut guest_io = TokioIo::new(guest);
                let _ = tokio::io::copy_bidirectional(&mut host_io, &mut guest_io).await;
            });
            return switching();
        }
        let slot = {
            let mut tunnels = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
            let slots = tunnels.entry(id.clone()).or_default();
            slots.retain(|s| !s.is_closed());
            let slot = if slots.is_empty() { None } else { Some(slots.remove(0)) };
            if slots.is_empty() {
                tunnels.remove(&id);
            }
            slot
        };
        let Some(slot) = slot else {
            return text(StatusCode::SERVICE_UNAVAILABLE, "The host isn't reachable through this link right now.");
        };
        let on_upgrade = hyper::upgrade::on(&mut req);
        tokio::spawn(async move {
            if let Ok(guest_io) = on_upgrade.await {
                let _ = slot.send(guest_io);
            }
        });
        switching()
    }
}

fn valid_id(id: &str) -> bool {
    (16..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn query(req: &Request<Incoming>, key: &str) -> Option<String> {
    req.uri().query()?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == key).then(|| v.to_owned())
    })
}

async fn read_json<T: serde::de::DeserializeOwned>(req: Request<Incoming>) -> Result<T, Box<Response<Body>>> {
    let body = Limited::new(req.into_body(), JSON_MAX)
        .collect()
        .await
        .map_err(|_| Box::new(text(StatusCode::PAYLOAD_TOO_LARGE, "Too large.")))?
        .to_bytes();
    serde_json::from_slice(&body).map_err(|e| Box::new(text(StatusCode::BAD_REQUEST, &format!("Not understood: {e}"))))
}

fn json<T: serde::Serialize>(status: StatusCode, value: &T) -> Response<Body> {
    let mut resp = Response::new(Full::new(Bytes::from(serde_json::to_vec(value).unwrap_or_default())));
    *resp.status_mut() = status;
    resp.headers_mut().insert(hyper::header::CONTENT_TYPE, hyper::header::HeaderValue::from_static("application/json"));
    resp
}

fn text(status: StatusCode, message: &str) -> Response<Body> {
    let mut resp = Response::new(Full::new(Bytes::from(message.to_owned())));
    *resp.status_mut() = status;
    resp.headers_mut().insert(hyper::header::CONTENT_TYPE, hyper::header::HeaderValue::from_static("text/plain; charset=utf-8"));
    resp
}

fn empty(status: StatusCode) -> Response<Body> {
    let mut resp = Response::new(Full::new(Bytes::new()));
    *resp.status_mut() = status;
    resp
}

fn unauthorized() -> Response<Body> {
    text(StatusCode::UNAUTHORIZED, "This relay doesn't know that host token.")
}

fn switching() -> Response<Body> {
    let mut resp = empty(StatusCode::SWITCHING_PROTOCOLS);
    resp.headers_mut().insert(hyper::header::CONNECTION, hyper::header::HeaderValue::from_static("upgrade"));
    resp.headers_mut().insert(hyper::header::UPGRADE, hyper::header::HeaderValue::from_static(api::TUNNEL_PROTOCOL));
    resp
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A fresh host token and the line that admits it.
pub fn new_token(name: &str) -> Result<(String, String), String> {
    let token = crate::seal::random_id(32).map_err(|e| e.to_string())?;
    let digest = sha256_hex(token.as_bytes());
    Ok((token, format!("[[hosts]]\nname = {name:?}\ntoken_sha256 = \"{digest}\"\n")))
}
