//! The relay end to end: a real server on loopback, with local stand-ins
//! for APNs (HTTP/2), Google's token endpoint and FCM, and a UnifiedPush
//! server. The keys in `fixtures/` are throwaway test keys.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use hyper_util::rt::{TokioExecutor, TokioIo};
use orbit_relay::api::{BoxKind, BoxSpec, Inbox, PushKind, PushRequest, PushResult, Target};
use orbit_relay::payload::{Alert, AlertKind, Answer, AnswerReply, Notice};
use orbit_relay::seal::{PushKey, b64, sha256_hex, unb64};
use orbit_relay::server::config::{ApnsConfig, FcmConfig, HostEntry};
use orbit_relay::server::{Config, Relay};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

const TOKEN: &str = "host-token-for-tests-0123456789";
const APNS_KEY: &str = include_str!("fixtures/test-apns-key.p8");
const FCM_KEY: &str = include_str!("fixtures/test-fcm-key.pem");

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    h2: bool,
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// A server answering every request with `reply(path)`, recording each.
async fn fake(h2: bool, reply: fn(&str) -> (u16, &'static str)) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: Log = Arc::default();
    let seen = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let seen = seen.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let seen = seen.clone();
                    async move {
                        let path = req.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default();
                        let headers = req
                            .headers()
                            .iter()
                            .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or_default().to_owned()))
                            .collect();
                        let is_h2 = req.version() == hyper::Version::HTTP_2;
                        let body = req.into_body().collect().await.unwrap().to_bytes().to_vec();
                        seen.lock().unwrap().push(Seen { path: path.clone(), headers, body, h2: is_h2 });
                        let (status, text) = reply(&path);
                        let mut resp = Response::new(Full::new(Bytes::from_static(text.as_bytes())));
                        *resp.status_mut() = hyper::StatusCode::from_u16(status).unwrap();
                        Ok::<_, Infallible>(resp)
                    }
                });
                let io = TokioIo::new(stream);
                if h2 {
                    let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new()).serve_connection(io, service).await;
                } else {
                    let _ = hyper::server::conn::http1::Builder::new().serve_connection(io, service).await;
                }
            });
        }
    });
    (format!("http://{addr}"), log)
}

fn header<'a>(seen: &'a Seen, name: &str) -> Option<&'a str> {
    seen.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

struct Harness {
    base: String,
    apns: Log,
    fcm: Log,
    up: Log,
    up_base: String,
    _dir: tempfile::TempDir,
    _stop: tokio::sync::oneshot::Sender<()>,
}

async fn start_with(dir: tempfile::TempDir) -> Harness {
    let (apns_base, apns) = fake(true, |path| {
        if path.contains("dead") { (410, r#"{"reason":"Unregistered"}"#) } else { (200, "") }
    })
    .await;
    let (fcm_base, fcm) = fake(false, |path| {
        if path == "/token" {
            (200, r#"{"access_token":"ya29.test","expires_in":3600}"#)
        } else {
            (200, r#"{"name":"projects/orbit-test/messages/1"}"#)
        }
    })
    .await;
    let (up_base, up) = fake(false, |path| if path.contains("gone") { (404, "") } else { (201, "") }).await;
    let account = serde_json::json!({
        "type": "service_account",
        "project_id": "orbit-test",
        "client_email": "relay@orbit-test.iam.gserviceaccount.com",
        "private_key": FCM_KEY,
        "token_uri": format!("{fcm_base}/token"),
    });
    let config = Config {
        listen: "127.0.0.1:0".into(),
        data: dir.path().to_owned(),
        hosts: vec![HostEntry { name: "test".into(), token_sha256: sha256_hex(TOKEN.as_bytes()) }],
        apns: Some(ApnsConfig {
            team_id: "TEAM123456".into(),
            key_id: "KEY1234567".into(),
            key_pem: Some(APNS_KEY.into()),
            endpoint: Some(apns_base.clone()),
            sandbox_endpoint: Some(apns_base),
            ..Default::default()
        }),
        fcm: Some(FcmConfig { service_account_json: Some(account.to_string()), endpoint: Some(fcm_base), ..Default::default() }),
        unifiedpush: true,
        max_held: 3,
        hold_days: 7,
    };
    let relay = Relay::new(&config).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(relay.serve(listener, async move {
        let _ = stopped.await;
    }));
    Harness { base: format!("http://{addr}"), apns, fcm, up, up_base, _dir: dir, _stop: stop }
}

async fn start() -> Harness {
    start_with(tempfile::tempdir().unwrap()).await
}

/// One HTTP/1.1 request on a fresh connection: (status, body).
async fn call(base: &str, method: &str, path: &str, token: Option<&str>, headers: &[(&str, &str)], body: &[u8]) -> (u16, Vec<u8>) {
    let addr = base.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut head = format!("{method} {path} HTTP/1.1\r\nhost: {addr}\r\nconnection: close\r\ncontent-length: {}\r\n", body.len());
    if let Some(token) = token {
        head.push_str(&format!("authorization: Bearer {token}\r\n"));
    }
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    // A reply sent before the body was read may end in a reset.
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = stream.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    let text = String::from_utf8_lossy(&out).to_string();
    let status: u16 = text.split(' ').nth(1).unwrap().parse().unwrap();
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let raw = out[split..].to_vec();
    // Chunked bodies (unknown length) don't happen: every reply is Full.
    (status, raw)
}

async fn push(h: &Harness, request: &PushRequest) -> PushResult {
    let (status, body) = call(&h.base, "POST", "/v1/push", Some(TOKEN), &[], &serde_json::to_vec(request).unwrap()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

fn alert() -> Notice {
    Notice::Alert(Alert {
        kind: AlertKind::Approval,
        host: "studio".into(),
        thread: 9,
        title: "Deploy".into(),
        body: "Run the migration".into(),
        request: Some(4),
        actions: vec![],
        at_ms: 1,
    })
}

#[tokio::test]
async fn health_and_auth() {
    let h = start().await;
    let (status, body) = call(&h.base, "GET", "/v1/health", None, &[], b"").await;
    assert_eq!(status, 200);
    let health: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["services"], serde_json::json!(["apns", "fcm", "unifiedpush"]));
    let req = PushRequest { to: Target::Fcm { token: "t".into() }, kind: PushKind::Alert, blob: "AA".into(), collapse: None, ttl_s: None, urgent: false };
    let body = serde_json::to_vec(&req).unwrap();
    assert_eq!(call(&h.base, "POST", "/v1/push", None, &[], &body).await.0, 401);
    assert_eq!(call(&h.base, "POST", "/v1/push", Some("wrong"), &[], &body).await.0, 401);
    assert_eq!(call(&h.base, "GET", "/v1/inbox", Some("wrong"), &[], b"").await.0, 401);
    assert_eq!(call(&h.base, "GET", "/nope", None, &[], b"").await.0, 404);
}

#[tokio::test]
async fn apns_gets_a_signed_http2_push_with_only_the_blob() {
    let h = start().await;
    let key = PushKey::generate().unwrap();
    let blob = alert().seal(&key, "dev-1").unwrap();
    let token = "a".repeat(64);
    let request = PushRequest {
        to: Target::Apns { token: token.clone(), topic: "dev.orbit.mobile".into(), sandbox: false },
        kind: PushKind::Alert,
        blob: blob.clone(),
        collapse: Some("a9.4".into()),
        ttl_s: Some(600),
        urgent: true,
    };
    let result = push(&h, &request).await;
    assert!(result.ok, "{result:?}");
    let seen = h.apns.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let s = &seen[0];
    assert!(s.h2, "APNs is HTTP/2 only");
    assert_eq!(s.path, format!("/3/device/{token}"));
    assert_eq!(header(s, "apns-push-type"), Some("alert"));
    assert_eq!(header(s, "apns-topic"), Some("dev.orbit.mobile"));
    assert_eq!(header(s, "apns-priority"), Some("10"));
    assert_eq!(header(s, "apns-collapse-id"), Some("a9.4"));
    assert!(header(s, "apns-expiration").is_some());
    // The provider token verifies with the key's public half.
    let jwt = header(s, "authorization").unwrap().strip_prefix("bearer ").unwrap();
    let parts: Vec<&str> = jwt.split('.').collect();
    let head: serde_json::Value = serde_json::from_slice(&unb64(parts[0]).unwrap()).unwrap();
    assert_eq!(head["kid"], "KEY1234567");
    let claims: serde_json::Value = serde_json::from_slice(&unb64(parts[1]).unwrap()).unwrap();
    assert_eq!(claims["iss"], "TEAM123456");
    let der = orbit_relay::server::push::pem_der(APNS_KEY).unwrap();
    let pair = ring::signature::EcdsaKeyPair::from_pkcs8(
        &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
        &der,
        &ring::rand::SystemRandom::new(),
    )
    .unwrap();
    use ring::signature::KeyPair as _;
    let public = ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, pair.public_key().as_ref().to_vec());
    public.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &unb64(parts[2]).unwrap()).expect("a valid ES256 signature");
    // The body: a placeholder and the sealed blob, nothing readable.
    let body: serde_json::Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(body["o"], blob.as_str());
    assert!(!String::from_utf8_lossy(&s.body).contains("migration"));
    let opened = Notice::open(&key, "dev-1", body["o"].as_str().unwrap()).unwrap();
    assert_eq!(opened, alert());

    // A Live Activity update goes to the activity's topic.
    let live = PushRequest { kind: PushKind::Live, ..request.clone() };
    assert!(push(&h, &live).await.ok);
    let seen = h.apns.lock().unwrap().clone();
    assert_eq!(header(&seen[1], "apns-push-type"), Some("liveactivity"));
    assert_eq!(header(&seen[1], "apns-topic"), Some("dev.orbit.mobile.push-type.liveactivity"));

    // A dead token says so, so the host can forget it.
    let dead = PushRequest { to: Target::Apns { token: format!("dead{}", "0".repeat(60)), topic: "dev.orbit.mobile".into(), sandbox: true }, ..request.clone() };
    let result = push(&h, &dead).await;
    assert!(!result.ok && result.gone, "{result:?}");
    // Not a token at all: refused before anything is sent.
    let bad = PushRequest { to: Target::Apns { token: "../../x".into(), topic: "dev.orbit.mobile".into(), sandbox: false }, ..request };
    assert!(push(&h, &bad).await.gone);
    assert_eq!(h.apns.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn fcm_gets_an_oauth_token_then_a_data_message() {
    let h = start().await;
    let request = PushRequest {
        to: Target::Fcm { token: "fcm-registration-token".into() },
        kind: PushKind::Alert,
        blob: "c2VhbGVk".into(),
        collapse: Some("a1".into()),
        ttl_s: None,
        urgent: true,
    };
    assert!(push(&h, &request).await.ok);
    assert!(push(&h, &request).await.ok);
    let seen = h.fcm.lock().unwrap().clone();
    // One token exchange, cached for the second push.
    assert_eq!(seen.iter().filter(|s| s.path == "/token").count(), 1);
    let exchange = &seen[0];
    let form = String::from_utf8(exchange.body.clone()).unwrap();
    assert!(form.starts_with("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion="));
    let assertion = form.split("assertion=").nth(1).unwrap();
    let claims: serde_json::Value = serde_json::from_slice(&unb64(assertion.split('.').nth(1).unwrap()).unwrap()).unwrap();
    assert_eq!(claims["iss"], "relay@orbit-test.iam.gserviceaccount.com");
    assert_eq!(claims["scope"], "https://www.googleapis.com/auth/firebase.messaging");
    let send = &seen[1];
    assert_eq!(send.path, "/v1/projects/orbit-test/messages:send");
    assert_eq!(header(send, "authorization"), Some("Bearer ya29.test"));
    let body: serde_json::Value = serde_json::from_slice(&send.body).unwrap();
    assert_eq!(body["message"]["data"]["o"], "c2VhbGVk");
    assert_eq!(body["message"]["android"]["priority"], "HIGH");
}

#[tokio::test]
async fn unifiedpush_gets_the_raw_sealed_bytes() {
    let h = start().await;
    let key = PushKey::generate().unwrap();
    let blob = alert().seal(&key, "phone").unwrap();
    let endpoint = format!("{}/upAbC?up=1", h.up_base);
    let request = PushRequest {
        to: Target::UnifiedPush { endpoint },
        kind: PushKind::Alert,
        blob: blob.clone(),
        collapse: Some("a9.4".into()),
        ttl_s: Some(120),
        urgent: true,
    };
    assert!(push(&h, &request).await.ok);
    let seen = h.up.lock().unwrap().clone();
    assert_eq!(seen[0].path, "/upAbC?up=1");
    assert_eq!(seen[0].body, unb64(&blob).unwrap());
    assert_eq!(header(&seen[0], "urgency"), Some("high"));
    assert_eq!(header(&seen[0], "ttl"), Some("120"));
    assert_eq!(header(&seen[0], "topic"), Some("a94"));
    let gone = PushRequest { to: Target::UnifiedPush { endpoint: format!("{}/gone", h.up_base) }, ..request.clone() };
    assert!(push(&h, &gone).await.gone);
    // Plain HTTP to anywhere but loopback is refused.
    let far = PushRequest { to: Target::UnifiedPush { endpoint: "http://example.com/up".into() }, ..request };
    let result = push(&h, &far).await;
    assert!(!result.ok && result.error.contains("https"));
}

#[tokio::test]
async fn drop_boxes_hold_webhooks_and_answers_until_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    let h = start_with(dir).await;
    let hook = "hook_0123456789abcdef";
    let mailbox = "device_0123456789abcdef";
    // Unknown box: refused.
    assert_eq!(call(&h.base, "POST", &format!("/v1/drop/{hook}"), None, &[], b"{}").await.0, 404);
    let spec = serde_json::to_vec(&BoxSpec { kind: BoxKind::Webhook, label: "GitHub".into() }).unwrap();
    assert_eq!(call(&h.base, "PUT", &format!("/v1/boxes/{hook}"), Some(TOKEN), &[], &spec).await.0, 204);
    let spec = serde_json::to_vec(&BoxSpec { kind: BoxKind::Device, label: "phone".into() }).unwrap();
    assert_eq!(call(&h.base, "PUT", &format!("/v1/boxes/{mailbox}"), Some(TOKEN), &[], &spec).await.0, 204);
    assert_eq!(call(&h.base, "PUT", "/v1/boxes/short", Some(TOKEN), &[], &spec).await.0, 404);

    // A long poll that a delivery wakes.
    let base = h.base.clone();
    let waiting = tokio::spawn(async move { call(&base, "GET", "/v1/inbox?wait=20", Some(TOKEN), &[], b"").await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let started = std::time::Instant::now();
    let headers = [("x-github-event", "push"), ("x-hub-signature-256", "sha256=abc"), ("cookie", "secret"), ("content-type", "application/json")];
    assert_eq!(call(&h.base, "POST", &format!("/v1/drop/{hook}"), None, &headers, br#"{"ref":"main"}"#).await.0, 202);
    let (status, body) = waiting.await.unwrap();
    assert_eq!(status, 200);
    assert!(started.elapsed() < Duration::from_secs(5));
    let inbox: Inbox = serde_json::from_slice(&body).unwrap();
    assert_eq!(inbox.items.len(), 1);
    let item = &inbox.items[0];
    assert_eq!(item.label, "GitHub");
    assert_eq!(unb64(&item.body).unwrap(), br#"{"ref":"main"}"#);
    assert!(item.headers.contains(&("x-github-event".into(), "push".into())));
    assert!(!item.headers.iter().any(|(k, _)| k == "cookie"));

    // A device's sealed answer, through its mailbox.
    let key = PushKey::generate().unwrap();
    let answer = Answer::new(9, 4, AnswerReply::Allow, 1_000).unwrap();
    let sealed = answer.seal(&key, "phone-id").unwrap();
    assert_eq!(call(&h.base, "POST", &format!("/v1/drop/{mailbox}"), None, &[], sealed.as_bytes()).await.0, 202);
    let (_, body) = call(&h.base, "GET", "/v1/inbox?kind=device", Some(TOKEN), &[], b"").await;
    let devices: Inbox = serde_json::from_slice(&body).unwrap();
    assert_eq!(devices.items.len(), 1);
    assert_eq!(devices.items[0].kind, BoxKind::Device);
    let (_, body) = call(&h.base, "GET", "/v1/inbox", Some(TOKEN), &[], b"").await;
    let inbox: Inbox = serde_json::from_slice(&body).unwrap();
    assert_eq!(inbox.items.len(), 2);
    let held = String::from_utf8(unb64(&inbox.items[1].body).unwrap()).unwrap();
    assert_eq!(Answer::open(&key, "phone-id", &held, 2_000).unwrap(), answer);

    // Full queue: the sender is told to come back later.
    call(&h.base, "POST", &format!("/v1/drop/{hook}"), None, &[], b"3").await;
    assert_eq!(call(&h.base, "POST", &format!("/v1/drop/{hook}"), None, &[], b"4").await.0, 503);

    // Acknowledged items go; the rest survive a restart.
    let ack = serde_json::to_vec(&serde_json::json!({ "ids": [inbox.items[0].id] })).unwrap();
    assert_eq!(call(&h.base, "POST", "/v1/inbox/ack", Some(TOKEN), &[], &ack).await.0, 204);
    let reopened = orbit_relay::server::store::Store::open(&path, 3, 1 << 40).unwrap().inbox(&sha256_hex(TOKEN.as_bytes()), None, 0).len();
    assert_eq!(reopened, 2);
    // An empty poll returns at its deadline.
    let (_, body) = call(&h.base, "GET", "/v1/inbox?wait=0", Some("wrong"), &[], b"").await;
    assert!(String::from_utf8_lossy(&body).contains("host token"));
    assert_eq!(call(&h.base, "DELETE", &format!("/v1/boxes/{hook}"), Some(TOKEN), &[], b"").await.0, 204);
    assert_eq!(call(&h.base, "POST", &format!("/v1/drop/{hook}"), None, &[], b"x").await.0, 404);
}

/// Opens an upgraded connection; returns the stream after the 101.
async fn upgrade(base: &str, path: &str, token: Option<&str>) -> Result<TcpStream, u16> {
    let addr = base.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut head = format!("GET {path} HTTP/1.1\r\nhost: {addr}\r\nconnection: upgrade\r\nupgrade: orbit-tunnel\r\n");
    if let Some(token) = token {
        head.push_str(&format!("authorization: Bearer {token}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await.unwrap() == 0 {
            break;
        }
        buf.push(byte[0]);
    }
    let status: u16 = String::from_utf8_lossy(&buf).split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
    if status == 101 { Ok(stream) } else { Err(status) }
}

#[tokio::test]
async fn guest_links_join_a_host_and_a_guest() {
    let h = start().await;
    let link = "guestlink_0123456789abcdef";
    // No host waiting yet.
    assert_eq!(upgrade(&h.base, &format!("/v1/tunnel/{link}"), None).await.err(), Some(503));
    // Claiming as host needs the host's token.
    assert_eq!(upgrade(&h.base, &format!("/v1/tunnel/{link}?role=host"), None).await.err(), Some(401));
    let mut host = upgrade(&h.base, &format!("/v1/tunnel/{link}?role=host"), Some(TOKEN)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut guest = upgrade(&h.base, &format!("/v1/tunnel/{link}"), None).await.unwrap();
    guest.write_all(b"hello host").await.unwrap();
    let mut buf = [0u8; 10];
    tokio::time::timeout(Duration::from_secs(5), host.read_exact(&mut buf)).await.unwrap().unwrap();
    assert_eq!(&buf, b"hello host");
    host.write_all(b"hi guest").await.unwrap();
    let mut buf = [0u8; 8];
    tokio::time::timeout(Duration::from_secs(5), guest.read_exact(&mut buf)).await.unwrap().unwrap();
    assert_eq!(&buf, b"hi guest");
    // The waiting connection was used: the next guest waits for another.
    assert_eq!(upgrade(&h.base, &format!("/v1/tunnel/{link}"), None).await.err(), Some(503));
    let _ = b64(b"");
}
