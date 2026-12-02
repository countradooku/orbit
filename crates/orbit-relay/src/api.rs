//! The relay's HTTP API, shared by the server and the hosts that use it.
//!
//! Hosts authenticate with `Authorization: Bearer <token>`, a token the
//! relay's operator issued (`orbit-relay new-token`). Everything else is a
//! capability: a drop box's id or a guest link's id is long and random, and
//! knowing it is what lets a forge post a webhook or a guest connect.
//!
//! | Method and path | Who | What |
//! |---|---|---|
//! | `GET /v1/health` | anyone | `ok`, and which push services are set up |
//! | `POST /v1/push` | host | forwards a [`PushRequest`]; answers [`PushResult`] |
//! | `PUT /v1/boxes/{id}` | host | opens a drop box ([`BoxSpec`]) |
//! | `DELETE /v1/boxes/{id}` | host | closes it, dropping what it holds |
//! | `POST /v1/drop/{id}` | anyone with the id | holds the body for the host (a webhook, a device's sealed answer) |
//! | `GET /v1/inbox?wait=25&kind=device` | host | what its boxes (of that [`BoxKind`]) hold ([`Inbox`]); waits up to `wait` seconds for something |
//! | `POST /v1/inbox/ack` | host | forgets delivered items ([`Ack`]) |
//! | `GET /v1/tunnel/{id}` (upgrade) | host with `?role=host`, or a guest | joins the two connections into one byte stream |

use serde::{Deserialize, Serialize};

/// The header a tunnel upgrade asks for.
pub const TUNNEL_PROTOCOL: &str = "orbit-tunnel";
/// Largest body a drop box takes (a webhook delivery).
pub const DROP_MAX: usize = 1024 * 1024;
/// Largest sealed push payload, in base64 characters (APNs and FCM take
/// 4 KB, envelope included).
pub const BLOB_MAX: usize = 3_400;

/// Where a push goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "service", rename_all = "snake_case")]
pub enum Target {
    /// Apple's push service. `topic` is the app's bundle id; `sandbox` for
    /// development builds.
    Apns {
        token: String,
        topic: String,
        #[serde(default)]
        sandbox: bool,
    },
    /// Firebase Cloud Messaging (Android with Google Play services).
    Fcm { token: String },
    /// A UnifiedPush endpoint (ntfy or another distributor). The relay
    /// posts the sealed bytes to it; a host can also post there itself.
    UnifiedPush { endpoint: String },
}

impl BoxKind {
    pub fn name(self) -> &'static str {
        match self {
            BoxKind::Webhook => "webhook",
            BoxKind::Device => "device",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "webhook" => Some(BoxKind::Webhook),
            "device" => Some(BoxKind::Device),
            _ => None,
        }
    }
}

impl Target {
    pub fn service(&self) -> &'static str {
        match self {
            Target::Apns { .. } => "apns",
            Target::Fcm { .. } => "fcm",
            Target::UnifiedPush { .. } => "unifiedpush",
        }
    }
}

/// What kind of push, which decides how the services deliver it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushKind {
    /// A notification the device shows once it opened the blob.
    #[default]
    Alert,
    /// A Live Activity update (iOS; `Target::Apns` with the activity's own
    /// push token). Elsewhere delivered as a data message.
    Live,
    /// The Live Activity is over.
    LiveEnd,
    /// Silent: the app or widget refreshes (a glance).
    Background,
    /// Starts a Live Activity (iOS 17.2+), sent to the app's push-to-start
    /// token; the blob is the activity's first state.
    LiveStart,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushRequest {
    pub to: Target,
    #[serde(default)]
    pub kind: PushKind,
    /// The sealed notice (URL-safe base64), opaque to the relay.
    pub blob: String,
    /// A newer push with the same id replaces the older one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapse: Option<String>,
    /// Seconds the service keeps trying while the device is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_s: Option<u32>,
    /// Deliver now (wakes the device).
    #[serde(default)]
    pub urgent: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushResult {
    pub ok: bool,
    /// The service says the token is no longer valid: the host forgets it.
    #[serde(default)]
    pub gone: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// What a drop box holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoxKind {
    /// Webhook deliveries from a forge or any service, held while the host
    /// is offline.
    #[default]
    Webhook,
    /// A paired device's sealed answers.
    Device,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoxSpec {
    #[serde(default)]
    pub kind: BoxKind,
    /// The host's own name for it ("GitHub pushes", a device id).
    #[serde(default)]
    pub label: String,
}

/// One held delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItem {
    /// Increasing per relay; acknowledge with it.
    pub id: u64,
    #[serde(rename = "box")]
    pub box_id: String,
    pub kind: BoxKind,
    pub label: String,
    pub at_ms: u64,
    /// The request's content type and the headers that identify a
    /// delivery (`X-GitHub-Event`, `X-Hub-Signature-256`, …), lowercased.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// The body, URL-safe base64.
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inbox {
    pub items: Vec<InboxItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {
    pub ids: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
    pub version: String,
    /// Push services this relay can reach: `apns`, `fcm`, `unifiedpush`.
    pub services: Vec<String>,
}

/// Headers a drop box keeps from a delivery (lowercase). Everything else
/// (cookies, proxies' headers) is dropped.
pub fn kept_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "content-type"
        || name == "user-agent"
        || name.starts_with("x-github-")
        || name.starts_with("x-gitlab-")
        || name.starts_with("x-hub-signature")
        || name.starts_with("x-gitea-")
        || name.starts_with("x-linear-")
        || name == "linear-signature"
        || name == "linear-delivery"
        || name.starts_with("x-orbit-")
        || name.starts_with("webhook-")
}
