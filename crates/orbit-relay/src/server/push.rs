//! Forwarding to the push services: APNs (HTTP/2, an ES256 provider
//! token), FCM's HTTP v1 API (an OAuth token from a service account,
//! RS256) and UnifiedPush endpoints (the sealed bytes, as is).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::Request;
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, RSA_PKCS1_SHA256, RsaKeyPair};
use serde::Deserialize;

use super::config::{ApnsConfig, FcmConfig};
use crate::api::{PushKind, PushRequest, PushResult, Target};
use crate::seal::{b64, unb64};

const TIMEOUT: Duration = Duration::from_secs(15);
/// APNs wants a provider token refreshed between 20 and 60 minutes.
const APNS_TOKEN_LIFE: Duration = Duration::from_secs(40 * 60);
const FCM_SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";

type HttpsClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

pub struct Pushers {
    /// HTTP/1.1 or HTTP/2, as the server offers (FCM, UnifiedPush).
    any: HttpsClient,
    /// HTTP/2 only, as APNs requires (prior knowledge over plain HTTP,
    /// which only loopback fakes use).
    h2: HttpsClient,
    apns: Option<Apns>,
    fcm: Option<Fcm>,
    unifiedpush: bool,
}

struct Apns {
    team_id: String,
    key_id: String,
    key: EcdsaKeyPair,
    endpoint: String,
    sandbox_endpoint: String,
    token: Mutex<Option<(String, Instant)>>,
}

struct Fcm {
    project: String,
    email: String,
    key: RsaKeyPair,
    token_uri: String,
    endpoint: String,
    token: tokio::sync::Mutex<Option<(String, Instant)>>,
}

#[derive(Deserialize)]
struct ServiceAccount {
    project_id: String,
    client_email: String,
    private_key: String,
    #[serde(default)]
    token_uri: String,
}

impl Pushers {
    pub fn new(apns: Option<&ApnsConfig>, fcm: Option<&FcmConfig>, unifiedpush: bool) -> Result<Self, String> {
        let apns = apns.map(Apns::load).transpose()?;
        let fcm = fcm.map(Fcm::load).transpose()?;
        Ok(Self { any: client(false)?, h2: client(true)?, apns, fcm, unifiedpush })
    }

    /// The services this relay can reach.
    pub fn services(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.apns.is_some() {
            out.push("apns".to_owned());
        }
        if self.fcm.is_some() {
            out.push("fcm".to_owned());
        }
        if self.unifiedpush {
            out.push("unifiedpush".to_owned());
        }
        out
    }

    pub async fn push(&self, request: &PushRequest) -> PushResult {
        if request.blob.len() > crate::api::BLOB_MAX {
            return failed("The payload is too large for a push.");
        }
        let result = match &request.to {
            Target::Apns { token, topic, sandbox } => match &self.apns {
                Some(apns) => apns.send(&self.h2, token, topic, *sandbox, request).await,
                None => Err("This relay has no APNs key.".to_owned()),
            },
            Target::Fcm { token } => match &self.fcm {
                Some(fcm) => fcm.send(&self.any, token, request).await,
                None => Err("This relay has no FCM credentials.".to_owned()),
            },
            Target::UnifiedPush { endpoint } if self.unifiedpush => unifiedpush(&self.any, endpoint, request).await,
            Target::UnifiedPush { .. } => Err("UnifiedPush is turned off on this relay.".to_owned()),
        };
        match result {
            Ok(result) => result,
            Err(error) => failed(&error),
        }
    }
}

fn failed(error: &str) -> PushResult {
    PushResult { ok: false, gone: false, error: error.to_owned() }
}

fn client(h2_only: bool) -> Result<HttpsClient, String> {
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    let builder = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_native_roots(provider)
        .map_err(|e| format!("couldn't load the system's certificates: {e}"))?
        .https_or_http();
    let https = if h2_only { builder.enable_http2().build() } else { builder.enable_all_versions().build() };
    let mut client = Client::builder(TokioExecutor::new());
    client.pool_idle_timeout(Duration::from_secs(60));
    if h2_only {
        client.http2_only(true);
    }
    Ok(client.build(https))
}

/// Plain HTTP only to loopback (tests, a ntfy on the same machine).
fn checked(url: &str) -> Result<hyper::Uri, String> {
    let uri: hyper::Uri = url.parse().map_err(|_| format!("“{url}” is not an address."))?;
    let loopback = matches!(uri.host(), Some("127.0.0.1" | "localhost" | "[::1]" | "::1"));
    if uri.scheme_str() != Some("https") && !loopback {
        return Err(format!("Use an https:// address (got {url})."));
    }
    Ok(uri)
}

async fn send(client: &HttpsClient, method: &str, url: &str, headers: &[(&str, String)], body: Vec<u8>) -> Result<(u16, Bytes), String> {
    let uri = checked(url)?;
    let host = uri.host().unwrap_or_default().to_owned();
    let mut request = Request::builder().method(method).uri(uri).header("user-agent", concat!("orbit-relay/", env!("CARGO_PKG_VERSION")));
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let request = request.body(Full::new(Bytes::from(body))).map_err(|e| format!("couldn't build the request: {e}"))?;
    let work = async {
        let response = client.request(request).await.map_err(|e| format!("couldn't reach {host}: {e}"))?;
        let status = response.status().as_u16();
        let body = Limited::new(response.into_body(), 64 * 1024)
            .collect()
            .await
            .map_err(|e| format!("{host} closed the connection: {e}"))?
            .to_bytes();
        Ok((status, body))
    };
    tokio::time::timeout(TIMEOUT, work).await.map_err(|_| format!("{host} didn't answer in time."))?
}

/// The DER inside a PEM file's first block.
pub fn pem_der(text: &str) -> Result<Vec<u8>, String> {
    let body: String = text.lines().map(str::trim).filter(|l| !l.starts_with("-----") && !l.is_empty()).collect();
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(body).map_err(|_| "the key isn't a PEM file".to_owned())
}

/// A compact JWT signed by `sign`.
fn jwt(header: &serde_json::Value, claims: &serde_json::Value, sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, String>) -> Result<String, String> {
    let input = format!("{}.{}", b64(header.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
    let signature = sign(input.as_bytes())?;
    Ok(format!("{input}.{}", b64(&signature)))
}

fn now_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Apns {
    fn load(config: &ApnsConfig) -> Result<Self, String> {
        let pem = config.key_pem()?;
        let der = pem_der(&pem)?;
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new())
            .map_err(|e| format!("the APNs key isn't a P-256 key: {e}"))?;
        Ok(Self {
            team_id: config.team_id.clone(),
            key_id: config.key_id.clone(),
            key,
            endpoint: config.endpoint.clone().unwrap_or_else(|| "https://api.push.apple.com".into()),
            sandbox_endpoint: config.sandbox_endpoint.clone().unwrap_or_else(|| "https://api.sandbox.push.apple.com".into()),
            token: Mutex::new(None),
        })
    }

    fn provider_token(&self) -> Result<String, String> {
        let mut cached = self.token.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((token, at)) = cached.as_ref()
            && at.elapsed() < APNS_TOKEN_LIFE
        {
            return Ok(token.clone());
        }
        let header = serde_json::json!({ "alg": "ES256", "kid": self.key_id });
        let claims = serde_json::json!({ "iss": self.team_id, "iat": now_s() });
        let token = jwt(&header, &claims, |input| {
            self.key.sign(&SystemRandom::new(), input).map(|s| s.as_ref().to_vec()).map_err(|_| "couldn't sign the APNs token".to_owned())
        })?;
        *cached = Some((token.clone(), Instant::now()));
        Ok(token)
    }

    async fn send(&self, client: &HttpsClient, token: &str, topic: &str, sandbox: bool, request: &PushRequest) -> Result<PushResult, String> {
        if token.len() < 32 || token.len() > 400 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(PushResult { ok: false, gone: true, error: "Not an APNs device token.".into() });
        }
        if topic.is_empty() || !topic.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
            return Err("Not an app's bundle id.".into());
        }
        let base = if sandbox { &self.sandbox_endpoint } else { &self.endpoint };
        let url = format!("{}/3/device/{token}", base.trim_end_matches('/'));
        let (push_type, topic, priority, body) = apns_body(topic, request);
        let mut headers = vec![
            ("authorization", format!("bearer {}", self.provider_token()?)),
            ("apns-topic", topic),
            ("apns-push-type", push_type.to_owned()),
            ("apns-priority", priority.to_string()),
            ("content-type", "application/json".to_owned()),
        ];
        if let Some(collapse) = request.collapse.as_deref().filter(|c| !c.is_empty() && c.len() <= 64) {
            headers.push(("apns-collapse-id", collapse.to_owned()));
        }
        if let Some(ttl) = request.ttl_s {
            headers.push(("apns-expiration", (now_s() + u64::from(ttl)).to_string()));
        }
        let (status, body) = send(client, "POST", &url, &headers, body.to_string().into_bytes()).await?;
        let reason = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("reason").and_then(|r| r.as_str()).map(str::to_owned))
            .unwrap_or_default();
        Ok(match status {
            200 => PushResult { ok: true, ..PushResult::default() },
            410 => PushResult { ok: false, gone: true, error: "APNs: the device token is no longer valid.".into() },
            400 if matches!(reason.as_str(), "BadDeviceToken" | "DeviceTokenNotForTopic") => {
                PushResult { ok: false, gone: true, error: format!("APNs: {reason}") }
            }
            _ => PushResult { ok: false, gone: false, error: format!("APNs answered {status} {reason}").trim().to_owned() },
        })
    }
}

/// The APNs push type, topic, priority and JSON body for a request. The
/// visible text is a placeholder the Notification Service Extension
/// replaces once it opened `o`; a device that can't open it still shows
/// that something happened.
pub fn apns_body(topic: &str, request: &PushRequest) -> (&'static str, String, u8, serde_json::Value) {
    match request.kind {
        PushKind::Alert => {
            let mut aps = serde_json::json!({
                "alert": { "title": "Orbit", "body": "An agent needs your attention" },
                "mutable-content": 1,
                "sound": "default",
            });
            if request.urgent {
                aps["interruption-level"] = "time-sensitive".into();
            }
            ("alert", topic.to_owned(), if request.urgent { 10 } else { 5 }, serde_json::json!({ "aps": aps, "o": request.blob }))
        }
        PushKind::LiveStart => {
            let aps = serde_json::json!({
                "timestamp": now_s(),
                "event": "start",
                "attributes-type": "OrbitTurnAttributes",
                "attributes": { "o": request.blob },
                "content-state": { "o": request.blob },
                "alert": { "title": "Orbit", "body": "An agent is working" },
            });
            ("liveactivity", format!("{topic}.push-type.liveactivity"), 10, serde_json::json!({ "aps": aps }))
        }
        PushKind::Live | PushKind::LiveEnd => {
            let event = if request.kind == PushKind::LiveEnd { "end" } else { "update" };
            let mut aps = serde_json::json!({
                "timestamp": now_s(),
                "event": event,
                "content-state": { "o": request.blob },
            });
            if request.kind == PushKind::LiveEnd {
                // Stays on the Lock Screen a few minutes, then goes.
                aps["dismissal-date"] = (now_s() + 15 * 60).into();
            }
            ("liveactivity", format!("{topic}.push-type.liveactivity"), if request.urgent { 10 } else { 5 }, serde_json::json!({ "aps": aps }))
        }
        PushKind::Background => {
            ("background", topic.to_owned(), 5, serde_json::json!({ "aps": { "content-available": 1 }, "o": request.blob }))
        }
    }
}

impl Fcm {
    fn load(config: &FcmConfig) -> Result<Self, String> {
        let text = config.service_account_json()?;
        let account: ServiceAccount = serde_json::from_str(&text).map_err(|e| format!("the FCM service account file isn't valid: {e}"))?;
        let der = pem_der(&account.private_key)?;
        let key = RsaKeyPair::from_pkcs8(&der).map_err(|e| format!("the FCM service account key isn't an RSA key: {e}"))?;
        let token_uri = config
            .token_uri
            .clone()
            .or_else(|| Some(account.token_uri.clone()).filter(|u| !u.is_empty()))
            .unwrap_or_else(|| "https://oauth2.googleapis.com/token".into());
        Ok(Self {
            project: account.project_id,
            email: account.client_email,
            key,
            token_uri,
            endpoint: config.endpoint.clone().unwrap_or_else(|| "https://fcm.googleapis.com".into()),
            token: tokio::sync::Mutex::new(None),
        })
    }

    async fn access_token(&self, client: &HttpsClient) -> Result<String, String> {
        let mut cached = self.token.lock().await;
        if let Some((token, until)) = cached.as_ref()
            && Instant::now() < *until
        {
            return Ok(token.clone());
        }
        let now = now_s();
        let header = serde_json::json!({ "alg": "RS256", "typ": "JWT" });
        let claims = serde_json::json!({ "iss": self.email, "scope": FCM_SCOPE, "aud": self.token_uri, "iat": now, "exp": now + 3600 });
        let assertion = jwt(&header, &claims, |input| {
            let mut signature = vec![0; self.key.public().modulus_len()];
            self.key
                .sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), input, &mut signature)
                .map_err(|_| "couldn't sign the FCM token request".to_owned())?;
            Ok(signature)
        })?;
        let form = format!("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}");
        let headers = [("content-type", "application/x-www-form-urlencoded".to_owned())];
        let (status, body) = send(client, "POST", &self.token_uri, &headers, form.into_bytes()).await?;
        #[derive(Deserialize)]
        struct TokenReply {
            access_token: String,
            #[serde(default)]
            expires_in: u64,
        }
        if status != 200 {
            return Err(format!("Google refused the FCM credentials ({status})."));
        }
        let reply: TokenReply = serde_json::from_slice(&body).map_err(|_| "Google's token answer wasn't understood.".to_owned())?;
        let life = Duration::from_secs(reply.expires_in.clamp(120, 3600) - 60);
        *cached = Some((reply.access_token.clone(), Instant::now() + life));
        Ok(reply.access_token)
    }

    async fn send(&self, client: &HttpsClient, token: &str, request: &PushRequest) -> Result<PushResult, String> {
        let access = self.access_token(client).await?;
        let url = format!("{}/v1/projects/{}/messages:send", self.endpoint.trim_end_matches('/'), self.project);
        let body = fcm_body(token, request);
        let headers = [("authorization", format!("Bearer {access}")), ("content-type", "application/json".to_owned())];
        let (status, reply) = send(client, "POST", &url, &headers, body.to_string().into_bytes()).await?;
        let error_status = serde_json::from_slice::<serde_json::Value>(&reply)
            .ok()
            .and_then(|v| v.pointer("/error/status").and_then(|s| s.as_str()).map(str::to_owned))
            .unwrap_or_default();
        Ok(match status {
            200 => PushResult { ok: true, ..PushResult::default() },
            404 => PushResult { ok: false, gone: true, error: "FCM: the registration token is no longer valid.".into() },
            _ if error_status == "UNREGISTERED" => PushResult { ok: false, gone: true, error: "FCM: UNREGISTERED".into() },
            _ => PushResult { ok: false, gone: false, error: format!("FCM answered {status} {error_status}").trim().to_owned() },
        })
    }
}

/// FCM data message: the app's messaging service opens `o` and decides
/// what to show, so it is never a notification message.
pub fn fcm_body(token: &str, request: &PushRequest) -> serde_json::Value {
    let kind = match request.kind {
        PushKind::Alert => "alert",
        PushKind::Live | PushKind::LiveStart => "live",
        PushKind::LiveEnd => "live_end",
        PushKind::Background => "background",
    };
    let mut android = serde_json::json!({ "priority": if request.urgent { "HIGH" } else { "NORMAL" } });
    if let Some(collapse) = &request.collapse {
        android["collapse_key"] = collapse.clone().into();
    }
    if let Some(ttl) = request.ttl_s {
        android["ttl"] = format!("{ttl}s").into();
    }
    serde_json::json!({ "message": { "token": token, "data": { "o": request.blob, "k": kind }, "android": android } })
}

async fn unifiedpush(client: &HttpsClient, endpoint: &str, request: &PushRequest) -> Result<PushResult, String> {
    let bytes = unb64(&request.blob).map_err(|e| e.to_string())?;
    let mut headers = vec![
        ("content-type", "application/octet-stream".to_owned()),
        ("ttl", request.ttl_s.unwrap_or(86_400).to_string()),
        ("urgency", if request.urgent { "high" } else { "normal" }.to_owned()),
    ];
    if let Some(topic) = request.collapse.as_deref().map(topic_of).filter(|t| !t.is_empty()) {
        headers.push(("topic", topic));
    }
    let (status, _) = send(client, "POST", endpoint, &headers, bytes).await?;
    Ok(match status {
        200..=299 => PushResult { ok: true, ..PushResult::default() },
        404 | 410 => PushResult { ok: false, gone: true, error: "The UnifiedPush endpoint is gone.".into() },
        _ => PushResult { ok: false, gone: false, error: format!("The UnifiedPush server answered {status}.") },
    })
}

/// A Web Push `Topic`: at most 32 URL-safe base64 characters.
fn topic_of(collapse: &str) -> String {
    collapse.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(kind: PushKind) -> PushRequest {
        PushRequest {
            to: Target::Fcm { token: "t".into() },
            kind,
            blob: "QUJD".into(),
            collapse: Some("l7".into()),
            ttl_s: Some(60),
            urgent: true,
        }
    }

    #[test]
    fn apns_bodies_carry_only_the_blob() {
        let (kind, topic, priority, body) = apns_body("dev.orbit.app", &request(PushKind::Alert));
        assert_eq!((kind, topic.as_str(), priority), ("alert", "dev.orbit.app", 10));
        assert_eq!(body["o"], "QUJD");
        assert_eq!(body["aps"]["mutable-content"], 1);
        assert_eq!(body["aps"]["interruption-level"], "time-sensitive");
        let (kind, topic, _, body) = apns_body("dev.orbit.app", &request(PushKind::LiveEnd));
        assert_eq!((kind, topic.as_str()), ("liveactivity", "dev.orbit.app.push-type.liveactivity"));
        assert_eq!(body["aps"]["event"], "end");
        assert_eq!(body["aps"]["content-state"]["o"], "QUJD");
        let (kind, _, priority, body) = apns_body("dev.orbit.app", &request(PushKind::Background));
        assert_eq!((kind, priority), ("background", 5));
        assert_eq!(body["aps"]["content-available"], 1);
        let (kind, _, _, body) = apns_body("dev.orbit.app", &request(PushKind::LiveStart));
        assert_eq!(kind, "liveactivity");
        assert_eq!(body["aps"]["event"], "start");
        assert_eq!(body["aps"]["attributes-type"], "OrbitTurnAttributes");
        assert_eq!(body["aps"]["attributes"]["o"], "QUJD");
    }

    #[test]
    fn fcm_sends_data_messages() {
        let body = fcm_body("tok", &request(PushKind::Live));
        assert_eq!(body["message"]["token"], "tok");
        assert_eq!(body["message"]["data"]["k"], "live");
        assert_eq!(body["message"]["android"]["ttl"], "60s");
        assert!(body["message"].get("notification").is_none());
    }

    #[test]
    fn plain_http_only_to_loopback() {
        assert!(checked("http://127.0.0.1:9/x").is_ok());
        assert!(checked("http://example.com/x").is_err());
        assert!(checked("https://example.com/x").is_ok());
        assert_eq!(topic_of("a.b/c+d_e-f"), "abcd_e-f");
    }

    #[test]
    fn pem_blocks_decode() {
        assert_eq!(pem_der("-----BEGIN X-----\nQUJD\nREVG\n-----END X-----\n").unwrap(), b"ABCDEF");
        assert!(pem_der("not pem !").is_err());
    }
}
