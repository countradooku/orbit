//! Sharing this computer: its background host listens on the network for
//! devices paired with a short code (see `docs/REMOTE.md`, "Share this
//! computer", for the threat model).
//!
//! * Off by default. Turned on from Settings › Hosts, which picks an
//!   address: Tailscale's when there is one (WireGuard encrypts the
//!   traffic), else the local network's.
//! * **Pairing.** The host shows a code (`ABCD-EFGH`, 40 bits, ten
//!   minutes, five wrong tries). The other Orbit connects with it and a
//!   random nonce; the host answers with its own nonce, and both screens
//!   show the same six digits derived from the code and both nonces. The
//!   person at the host checks the digits match and allows the device; only
//!   then does the device get its own token (128 random bits). The host
//!   keeps only the token's SHA-256.
//! * **Devices** are listed with when they were last seen and revoked one
//!   by one; revoking closes their connections at once.
//! * The listener speaks the same protocol as the loopback endpoint, inside
//!   the encrypted transport of [`crate::noise`] (Noise XX). The host's
//!   public key is in the pairing link, and paired devices pin it. A client
//!   from before encryption is told to update.
//!
//! The pairing exchange is two JSON frames on a fresh (encrypted)
//! connection: the client sends a control request with `op: "pair"`; the
//! host answers `{"verify","nonce"}` at once and `{"token","device"}` (or
//! `{"error"}`) once the user decided. The digits bind the handshake, so a
//! man in the middle shows different digits on the two screens.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The file in the host's data folder: whether sharing is on, and the
/// paired devices (token digests only).
pub const FILE: &str = "share.json";
/// How long a pairing code works.
pub const CODE_TTL_MS: u64 = 10 * 60 * 1000;
/// Wrong codes before the current one stops working.
pub const CODE_TRIES: u32 = 5;
/// How long a device waits for the user at the host to decide.
pub const DECIDE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// Letters that read unambiguously (no 0/O, 1/I/L).
const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShareFile {
    pub enabled: bool,
    /// `ip:port`.
    pub listen: String,
    /// `tailscale serve` was turned on for the listener.
    pub serve: bool,
    pub devices: Vec<DeviceRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceRecord {
    pub id: String,
    pub name: String,
    /// Hex SHA-256 of the device's token.
    pub token_sha256: String,
    pub paired_ms: u64,
    pub last_seen_ms: u64,
    /// May read and triage threads only (`Command::allowed_read_only`).
    pub read_only: bool,
}

impl ShareFile {
    pub fn load(data_dir: &Path) -> Self {
        std::fs::read_to_string(data_dir.join(FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// Saves owner-only.
    pub fn save(&self, data_dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        crate::endpoint::write_private(&data_dir.join(FILE), &text)
    }

    /// The device a token belongs to.
    pub fn device_for(&self, token: &str) -> Option<&DeviceRecord> {
        let digest = sha256_hex(token.as_bytes());
        self.devices.iter().find(|d| constant_eq(&d.token_sha256, &digest))
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn constant_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `n` random bytes, hex.
pub fn random_hex(n: usize) -> io::Result<String> {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// A fresh pairing code, `ABCD-EFGH`.
pub fn new_code() -> io::Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let letters: String = bytes.iter().map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).collect();
    Ok(format!("{}-{}", &letters[..4], &letters[4..]))
}

/// A code as typed, for comparing: upper case, no dashes or spaces.
pub fn normalize_code(code: &str) -> String {
    code.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

/// Whether what the user typed is a pairing code rather than a token.
pub fn looks_like_code(text: &str) -> bool {
    let code = normalize_code(text);
    code.len() == 8 && code.bytes().all(|b| ALPHABET.contains(&b)) && text.trim().len() <= 10
}

/// What an Orbit from before the encrypted transport is told by a shared
/// host (and what a device paired before it hears too).
pub const UPDATE_TO_CONNECT: &str =
    "That computer now encrypts its connections. Update Orbit on this device if it’s older, then pair it again.";

/// What a shared host tells a device it doesn't know (never paired, or
/// removed there). Paired devices recognise it and stop retrying.
pub const NOT_PAIRED: &str = "This device isn’t paired with that computer, or it was removed there. Pair it again.";

/// The six digits both screens show for one exchange. `channel` is the
/// encrypted transport's handshake hash ([`crate::noise::Established`]):
/// someone relaying between two handshakes can't make the digits match.
pub fn verify_digits(code: &str, client_nonce: &str, host_nonce: &str, channel: &[u8]) -> String {
    let channel = crate::noise::to_hex(channel);
    let digest = Sha256::digest(format!("orbit-pair\n{}\n{client_nonce}\n{host_nonce}\n{channel}", normalize_code(code)).as_bytes());
    let n = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// The HTTPS port Tailscale serves the shared host's listener on (443 is
/// the guest links' web listener's).
pub const SERVE_PORT: u16 = 8443;

/// What `tailscale serve` forwards to for a listener on `listen`: the
/// address itself, or loopback for every network.
pub fn serve_target(listen: &str) -> Option<String> {
    let addr: std::net::SocketAddr = listen.trim().parse().ok()?;
    let ip = if addr.ip().is_unspecified() { std::net::IpAddr::from([127, 0, 0, 1]) } else { addr.ip() };
    Some(std::net::SocketAddr::new(ip, addr.port()).to_string())
}

/// `wss://<machine>.<tailnet>.ts.net:8443/` for a machine's tailnet name.
pub fn serve_url(dns_name: &str) -> String {
    format!("wss://{dns_name}:{SERVE_PORT}/")
}

/// The address a paired device should use, from the host's sharing status:
/// Tailscale serve's `wss://` name when it serves the listener, else the
/// one listened on or, listening on every network, the first address
/// (Tailscale's first). `ws://ip:port/`.
pub fn pair_host(status: &orbit_proto::ShareStatus) -> Option<String> {
    if !status.serve_url.is_empty() {
        return Some(status.serve_url.clone());
    }
    let listen: std::net::SocketAddr = status.listen.trim().parse().ok()?;
    let ip = if listen.ip().is_unspecified() {
        let mut addresses: Vec<_> = status.addresses.iter().collect();
        addresses.sort_by_key(|a| !a.encrypted);
        addresses.first()?.ip.parse().ok()?
    } else {
        listen.ip()
    };
    // SocketAddr brackets an IPv6 address.
    Some(format!("ws://{}/", std::net::SocketAddr::new(ip, listen.port())))
}

/// The pairing link another device opens (or pastes into Add host):
/// `orbit://pair?host=<address>&code=<code>&key=<host key>`, percent-encoded.
/// The key (from [`ShareStatus::key`](orbit_proto::ShareStatus)) is pinned
/// by the device; an empty one is left out.
pub fn pair_link(host: &str, code: &str, key: &str) -> String {
    fn encode(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for byte in text.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(byte as char),
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    }
    let mut link = format!("orbit://pair?host={}&code={}", encode(host), encode(code));
    if !key.trim().is_empty() {
        link.push_str(&format!("&key={}", encode(key.trim())));
    }
    link
}

/// The address (with the pinned key, see [`crate::noise::with_key`], when
/// the link carries one) and the code a pairing link carries (the inverse
/// of [`pair_link`]). Tolerates surrounding whitespace; `None` for anything
/// that is not an `orbit://pair` link with both values.
pub fn parse_pair_link(text: &str) -> Option<(String, String)> {
    let text = text.trim();
    let scheme_end = text.find("://")?;
    if !text[..scheme_end].eq_ignore_ascii_case("orbit") {
        return None;
    }
    let rest = &text[scheme_end + 3..];
    let (target, query) = rest.split_once('?')?;
    if !target.trim_end_matches('/').eq_ignore_ascii_case("pair") {
        return None;
    }
    let query = query.split('#').next().unwrap_or_default();
    let value = |key: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| percent_decode(v))
            .filter(|v| !v.is_empty())
    };
    let host = value("host")?;
    let code = value("code")?;
    let url = match value("key") {
        Some(key) => crate::noise::with_key(&host, &key),
        None => host,
    };
    Some((url, code))
}

/// `%XX` escapes and `+` as a space; `None` on a broken escape or bytes
/// that are not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = text.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The host's first answer to a pairing request.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PairChallenge {
    pub verify: String,
    pub nonce: String,
    pub error: String,
}

/// The host's final answer.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PairResult {
    pub token: String,
    pub device: String,
    pub error: String,
}

/// A device paired with a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paired {
    /// The device's token.
    pub token: String,
    /// The host's address with its key pinned (`ws://ip:port/#key=…`):
    /// what to connect to from now on.
    pub url: String,
    /// The host key's fingerprint, to show.
    pub fingerprint: String,
}

/// Pairs with the host at `url` (`ws://ip:port/`, or with `#key=…` from a
/// pairing link, which must then match) using `code`, naming this device
/// `device`. `on_verify` gets the digits to show while the user at the
/// host decides. Blocking.
pub fn pair(url: &str, code: &str, device: &str, on_verify: impl FnOnce(String)) -> Result<Paired, String> {
    let nonce = random_hex(16).map_err(|e| e.to_string())?;
    let request = crate::host::ControlRequest {
        token: String::new(),
        op: "pair".into(),
        when: String::new(),
        code: normalize_code(code),
        device: device.trim().chars().take(64).collect(),
        nonce: nonce.clone(),
    };
    let body = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async move {
        let (mut link, channel) = crate::client::open_raw(url, true).await?;
        let (remote, channel) = channel.ok_or("The host didn’t encrypt the connection.")?;
        link.send(&body).await?;
        let first = tokio::time::timeout(std::time::Duration::from_secs(15), link.next())
            .await
            .map_err(|_| "The host didn’t answer.".to_owned())??
            .ok_or("The host closed the connection.")?;
        let challenge: PairChallenge = serde_json::from_slice(&first).map_err(|_| "The host doesn’t pair this way; update Orbit there.".to_owned())?;
        if !challenge.error.is_empty() {
            return Err(challenge.error);
        }
        let ours = verify_digits(code, &nonce, &challenge.nonce, &channel);
        if ours != challenge.verify {
            return Err("The host’s confirmation number doesn’t match this one; pairing stopped.".into());
        }
        on_verify(ours);
        let second = tokio::time::timeout(DECIDE_TIMEOUT + std::time::Duration::from_secs(10), link.next())
            .await
            .map_err(|_| "No one answered on the host.".to_owned())??
            .ok_or("The host closed the connection.")?;
        let result: PairResult = serde_json::from_slice(&second).map_err(|e| e.to_string())?;
        link.close().await;
        if !result.error.is_empty() {
            return Err(result.error);
        }
        let (base, _) = crate::noise::split_key(url);
        Ok(Paired {
            token: result.token,
            url: crate::noise::with_key(base, &crate::noise::to_hex(&remote)),
            fingerprint: crate::noise::fingerprint(&remote),
        })
    })
}

/// Asks the host at `url` (with its pinned key) to forget the device
/// whose token is `token`: removing a host on a phone removes the phone on
/// the host too. `Ok` once the host forgot it, or when it didn't know it
/// any more ([`NOT_PAIRED`]); an error when it couldn't be reached or is
/// too old to do this (then remove the device there by hand). Blocking.
pub fn unpair(url: &str, token: &str) -> Result<(), String> {
    let request = crate::host::ControlRequest { token: token.to_owned(), op: "unpair".into(), ..Default::default() };
    let body = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async move {
        let (mut link, channel) = tokio::time::timeout(std::time::Duration::from_secs(10), crate::client::open_raw(url, true))
            .await
            .map_err(|_| "The host didn’t answer.".to_owned())??;
        if channel.is_none() {
            return Err("The host didn’t encrypt the connection.".into());
        }
        link.send(&body).await?;
        let answer = tokio::time::timeout(std::time::Duration::from_secs(10), link.next())
            .await
            .map_err(|_| "The host didn’t answer.".to_owned())??
            .ok_or("The host closed the connection.")?;
        link.close().await;
        let result: PairResult = serde_json::from_slice(&answer).map_err(|e| e.to_string())?;
        if result.error.is_empty() || result.error == NOT_PAIRED { Ok(()) } else { Err(result.error) }
    })
}

/// This computer's name, as a paired device calls itself.
pub fn device_name() -> String {
    let from_env = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).ok();
    let from_file = || std::fs::read_to_string("/etc/hostname").ok();
    from_env.or_else(from_file).map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Orbit".into())
}

/// This computer's addresses other devices may reach, the most private
/// first: Tailscale's (100.64.0.0/10), then the local network's. Found
/// from the routes the system would use (no packet is sent).
pub fn addresses() -> Vec<orbit_proto::ShareAddress> {
    fn route_to(target: &str) -> Option<std::net::IpAddr> {
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.connect(target).ok()?;
        Some(socket.local_addr().ok()?.ip())
    }
    let tailscale = |ip: &std::net::IpAddr| match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..128).contains(&o[1])
        }
        _ => false,
    };
    let mut out = Vec::new();
    if let Some(ip) = route_to("100.100.100.100:53").filter(tailscale) {
        out.push(orbit_proto::ShareAddress { ip: ip.to_string(), label: "Tailscale".into(), encrypted: true });
    }
    if let Some(ip) = route_to("192.0.2.1:53").or_else(|| route_to("8.8.8.8:53")).filter(|ip| !ip.is_loopback() && !tailscale(ip)) {
        out.push(orbit_proto::ShareAddress { ip: ip.to_string(), label: "Local network".into(), encrypted: false });
    }
    out
}

#[cfg(feature = "engine")]
pub use serve::Share;

#[cfg(feature = "engine")]
mod serve {
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use orbit_core::EngineHandle;
    use orbit_proto::{PairRequest, PairedDevice, PairingCode, ShareCommand, ShareStatus, now_ms};

    use super::*;
    use crate::host::HostControl;

    /// The host's side of sharing: the listener, the code, requests waiting
    /// for the user, and the paired devices.
    pub struct Share {
        data_dir: PathBuf,
        /// The encrypted transport's static key.
        key: crate::noise::HostKey,
        engine: EngineHandle,
        control: Arc<HostControl>,
        inner: Mutex<Inner>,
        /// Push notifications for the paired devices.
        push: Arc<crate::push::Push>,
    }

    struct Inner {
        file: ShareFile,
        code: Option<(String, u64, u32)>,
        pending: Vec<(PairRequest, tokio::sync::oneshot::Sender<bool>)>,
        next_request: u64,
        listener: Option<tokio::sync::oneshot::Sender<()>>,
        error: Option<String>,
        /// Live connections per device: how many, closed on revoke, and
        /// whether they may only read and triage.
        connected: HashMap<String, Connected>,
        /// Tailscale serve: the `wss://` address while it serves the
        /// listener, whether a change is under way, and why it can't.
        serve_url: String,
        serve_busy: bool,
        serve_error: String,
    }

    /// A device's live connections.
    struct Connected {
        count: usize,
        revoked: tokio::sync::watch::Sender<bool>,
        read_only: tokio::sync::watch::Sender<bool>,
    }

    /// A paired device's connection; dropping it marks the device gone.
    pub struct DeviceGuard {
        share: Arc<Share>,
        device: String,
        /// Becomes `true` (or closes) when the device is revoked.
        pub revoked: tokio::sync::watch::Receiver<bool>,
        /// Whether the device may only read and triage; changes while it is
        /// connected (its connections then reconnect).
        pub read_only: tokio::sync::watch::Receiver<bool>,
    }

    impl DeviceGuard {
        /// The paired device's id.
        pub fn device(&self) -> &str {
            &self.device
        }
    }

    impl Drop for DeviceGuard {
        fn drop(&mut self) {
            let mut inner = self.share.lock();
            if let Some(Connected { count, .. }) = inner.connected.get_mut(&self.device) {
                *count -= 1;
                if *count == 0 {
                    inner.connected.remove(&self.device);
                }
            }
        }
    }

    impl Share {
        /// Reads `share.json` and listens when sharing is on.
        pub fn start(engine: EngineHandle, control: Arc<HostControl>, data_dir: &std::path::Path) -> Arc<Self> {
            let file = ShareFile::load(data_dir);
            let enabled = file.enabled;
            let key = crate::noise::HostKey::load_or_create(data_dir).unwrap_or_else(|err| {
                log::warn!("couldn’t keep the sharing key in {}: {err}", data_dir.display());
                crate::noise::HostKey::generate().expect("a key")
            });
            let push = crate::push::Push::start(engine.clone(), data_dir);
            let share = Arc::new(Self {
                data_dir: data_dir.to_owned(),
                key,
                push,
                engine,
                control,
                inner: Mutex::new(Inner {
                    file,
                    code: None,
                    pending: Vec::new(),
                    next_request: 1,
                    listener: None,
                    error: None,
                    connected: HashMap::new(),
                    serve_url: String::new(),
                    serve_busy: false,
                    serve_error: String::new(),
                }),
            });
            if enabled {
                share.listen();
            }
            if enabled && share.lock().file.serve {
                // Tailscale keeps serving across restarts (`--bg`): find
                // out whether it still does, and the name.
                share.serve(true, false);
            }
            share
        }

        /// Turns `tailscale serve` of the listener on or off (`run`: else
        /// only reads whether it serves), in the background; the status
        /// says how it went.
        fn serve(self: &Arc<Self>, on: bool, run: bool) {
            let Some(target) = serve_target(&self.lock().file.listen) else { return };
            self.lock().serve_busy = true;
            let share = self.clone();
            // Its own thread: called from inside a runtime or not.
            let spawned = std::thread::Builder::new().name("orbit-serve".into()).spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                runtime.block_on(serve_now(share, on, run, target));
            });
            if let Err(err) = spawned {
                let mut inner = self.lock();
                inner.serve_busy = false;
                inner.serve_error = err.to_string();
            }
        }
    }

    /// [`Share::serve`]'s work.
    async fn serve_now(share: Arc<Share>, on: bool, run: bool, target: String) {
        let port = format!("--https={SERVE_PORT}");
        let proxy = format!("http://{target}");
        let args: Vec<&str> = if on { vec!["serve", "--bg", &port, &proxy] } else { vec!["serve", &port, "off"] };
        let ran = if run { orbit_core::tailscale::run(&args).await.map(|_| ()) } else { Ok(()) };
        let status = orbit_core::tailscale::status(&target, SERVE_PORT).await;
        let mut inner = share.lock();
        inner.serve_busy = false;
        inner.serve_url = if status.serving { serve_url(&status.dns_name) } else { String::new() };
        inner.serve_error = match ran {
            Err(e) => format!("tailscale serve didn't {}: {e}", if on { "start" } else { "stop" }),
            Ok(()) if on && !status.serving => {
                if status.error.is_empty() { "Tailscale doesn't serve the listener.".to_owned() } else { status.error.clone() }
            }
            Ok(()) => String::new(),
        };
    }

    impl Share {
        /// The encrypted transport's key.
        pub fn key(&self) -> &crate::noise::HostKey {
            &self.key
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
            self.inner.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Push notifications for the paired devices.
        pub fn push(&self) -> &Arc<crate::push::Push> {
            &self.push
        }

        /// A paired device's name.
        pub fn paired_name(&self, id: &str) -> String {
            self.lock().file.devices.iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_else(|| id.to_owned())
        }

        fn save(&self, inner: &Inner) {
            if let Err(err) = inner.file.save(&self.data_dir) {
                log::warn!("couldn’t save {FILE}: {err}");
            }
        }

        pub fn status(&self) -> ShareStatus {
            let mut inner = self.lock();
            let now = now_ms();
            if inner.code.as_ref().is_some_and(|(_, expires, tries)| *expires <= now || *tries >= CODE_TRIES) {
                inner.code = None;
            }
            ShareStatus {
                enabled: inner.file.enabled,
                listen: inner.file.listen.clone(),
                error: inner.error.clone(),
                addresses: addresses(),
                code: inner.code.as_ref().map(|(code, expires, _)| PairingCode { code: code.clone(), expires_ms: *expires }),
                pending: inner.pending.iter().map(|(r, _)| r.clone()).collect(),
                devices: inner
                    .file
                    .devices
                    .iter()
                    .map(|d| PairedDevice {
                        id: d.id.clone(),
                        name: d.name.clone(),
                        paired_ms: d.paired_ms,
                        last_seen_ms: d.last_seen_ms,
                        connected: inner.connected.contains_key(&d.id),
                        read_only: d.read_only,
                    })
                    .collect(),
                key: self.key.public_hex(),
                serve_url: if inner.file.enabled { inner.serve_url.clone() } else { String::new() },
                serve_busy: inner.serve_busy,
                serve_error: inner.serve_error.clone(),
            }
        }

        pub fn command(self: &Arc<Self>, command: ShareCommand) -> Result<ShareStatus, String> {
            match command {
                ShareCommand::Status => {}
                ShareCommand::Enable { listen } => {
                    let addr: SocketAddr = listen.trim().parse().map_err(|_| format!("“{listen}” is not an address and port."))?;
                    {
                        let mut inner = self.lock();
                        inner.file.enabled = true;
                        inner.file.listen = addr.to_string();
                        self.save(&inner);
                    }
                    self.listen();
                }
                ShareCommand::Disable => {
                    let mut inner = self.lock();
                    inner.file.enabled = false;
                    inner.code = None;
                    for (_, decide) in inner.pending.drain(..) {
                        let _ = decide.send(false);
                    }
                    if let Some(stop) = inner.listener.take() {
                        let _ = stop.send(());
                    }
                    inner.error = None;
                    self.save(&inner);
                    drop(inner);
                    self.control.set_sharing(false);
                }
                ShareCommand::NewCode => {
                    let code = new_code().map_err(|e| e.to_string())?;
                    self.lock().code = Some((code, now_ms() + CODE_TTL_MS, 0));
                }
                ShareCommand::Confirm { request, accept } => {
                    let mut inner = self.lock();
                    let ix = inner.pending.iter().position(|(r, _)| r.id == request).ok_or("That request is gone.")?;
                    let (_, decide) = inner.pending.remove(ix);
                    let _ = decide.send(accept);
                }
                ShareCommand::Revoke { device } => {
                    let mut inner = self.lock();
                    inner.file.devices.retain(|d| d.id != device);
                    if let Some(connected) = inner.connected.remove(&device) {
                        let _ = connected.revoked.send(true);
                    }
                    self.save(&inner);
                }
                ShareCommand::Serve { on } => {
                    {
                        let mut inner = self.lock();
                        if on && !inner.file.enabled {
                            return Err("Share this computer first, then serve it through Tailscale.".into());
                        }
                        inner.file.serve = on;
                        inner.serve_error.clear();
                        self.save(&inner);
                    }
                    self.serve(on, true);
                }
                ShareCommand::SetReadOnly { device, read_only } => {
                    let mut inner = self.lock();
                    let record = inner.file.devices.iter_mut().find(|d| d.id == device).ok_or("That device isn’t paired.")?;
                    record.read_only = read_only;
                    if let Some(connected) = inner.connected.get(&device) {
                        connected.read_only.send_replace(read_only);
                    }
                    self.save(&inner);
                    drop(inner);
                    self.push.forget(&device);
                }
            }
            Ok(self.status())
        }

        /// (Re)starts the listener on the saved address.
        fn listen(self: &Arc<Self>) {
            let addr = {
                let mut inner = self.lock();
                if let Some(stop) = inner.listener.take() {
                    let _ = stop.send(());
                }
                inner.file.listen.parse::<SocketAddr>()
            };
            let addr = match addr {
                Ok(addr) => addr,
                Err(_) => {
                    self.lock().error = Some("No address to listen on.".into());
                    return;
                }
            };
            let listener = match std::net::TcpListener::bind(addr).and_then(|l| l.set_nonblocking(true).map(|()| l)) {
                Ok(listener) => listener,
                Err(err) => {
                    self.lock().error = Some(format!("Couldn’t listen on {addr}: {err}"));
                    return;
                }
            };
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
            {
                let mut inner = self.lock();
                inner.listener = Some(stop_tx);
                inner.error = None;
            }
            self.control.set_sharing(true);
            let share = self.clone();
            let spawned = std::thread::Builder::new().name("orbit-share".into()).spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime,
                    Err(err) => {
                        share.lock().error = Some(err.to_string());
                        return;
                    }
                };
                runtime.block_on(async move {
                    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
                    log::info!("sharing this computer on {addr}");
                    let engine = share.engine.clone();
                    let control = share.control.clone();
                    tokio::select! {
                        result = crate::server::serve_shared(engine, listener, share.clone(), control) => {
                            if let Err(err) = result {
                                share.lock().error = Some(err.to_string());
                            }
                        }
                        _ = stop_rx => log::info!("stopped sharing this computer"),
                    }
                });
            });
            if let Err(err) = spawned {
                self.lock().error = Some(err.to_string());
            }
        }

        /// A paired device's token: its id, and a guard for the
        /// connection.
        pub fn admit(self: &Arc<Self>, token: &str) -> Option<DeviceGuard> {
            let mut inner = self.lock();
            let record = inner.file.device_for(token)?;
            let (id, read_only) = (record.id.clone(), record.read_only);
            if let Some(device) = inner.file.devices.iter_mut().find(|d| d.id == id) {
                device.last_seen_ms = now_ms();
            }
            self.save(&inner);
            let entry = inner.connected.entry(id.clone()).or_insert_with(|| Connected {
                count: 0,
                revoked: tokio::sync::watch::channel(false).0,
                read_only: tokio::sync::watch::channel(read_only).0,
            });
            entry.count += 1;
            let (revoked, read_only) = (entry.revoked.subscribe(), entry.read_only.subscribe());
            Some(DeviceGuard { share: self.clone(), device: id, revoked, read_only })
        }

        /// A device asked to be forgotten, proving it with its own token:
        /// it goes, with its connections. Its id, or `None` when the token
        /// isn't a paired device's.
        pub fn unpair(&self, token: &str) -> Option<String> {
            let mut inner = self.lock();
            let id = inner.file.device_for(token)?.id.clone();
            inner.file.devices.retain(|d| d.id != id);
            if let Some(connected) = inner.connected.remove(&id) {
                let _ = connected.revoked.send(true);
            }
            self.save(&inner);
            Some(id)
        }

        /// A pairing request: checks the code and waits for the user.
        /// Returns the challenge to send now and the decision to await.
        pub fn begin_pair(
            &self,
            code: &str,
            device: &str,
            client_nonce: &str,
            channel: &[u8],
            from: String,
        ) -> Result<(PairChallenge, u64, tokio::sync::oneshot::Receiver<bool>), String> {
            let mut inner = self.lock();
            let now = now_ms();
            let Some((current, expires, tries)) = inner.code.as_mut() else {
                return Err("This computer isn’t pairing now. Show a new code on it and try again.".into());
            };
            if *expires <= now || *tries >= CODE_TRIES {
                inner.code = None;
                return Err("That code has expired. Show a new code on the other computer.".into());
            }
            if normalize_code(code) != normalize_code(current) {
                *tries += 1;
                return Err("That code is wrong.".into());
            }
            let code = current.clone();
            // One device per code.
            inner.code = None;
            let host_nonce = random_hex(16).map_err(|e| e.to_string())?;
            let verify = verify_digits(&code, client_nonce, &host_nonce, channel);
            let id = inner.next_request;
            inner.next_request += 1;
            let (tx, rx) = tokio::sync::oneshot::channel();
            let name = if device.trim().is_empty() { "Unnamed device".to_owned() } else { device.trim().to_owned() };
            inner.pending.push((PairRequest { id, device: name, verify: verify.clone(), from, at_ms: now }, tx));
            Ok((PairChallenge { verify, nonce: host_nonce, error: String::new() }, id, rx))
        }

        /// The user allowed request `id`: a token for the device.
        pub fn finish_pair(&self, id: u64, device: &str) -> Result<PairResult, String> {
            let token = random_hex(16).map_err(|e| e.to_string())?;
            let device_id = random_hex(6).map_err(|e| e.to_string())?;
            let mut inner = self.lock();
            inner.pending.retain(|(r, _)| r.id != id);
            let now = now_ms();
            inner.file.devices.push(DeviceRecord {
                id: device_id.clone(),
                name: if device.trim().is_empty() { "Unnamed device".into() } else { device.trim().to_owned() },
                token_sha256: sha256_hex(token.as_bytes()),
                paired_ms: now,
                last_seen_ms: now,
                read_only: false,
            });
            self.save(&inner);
            Ok(PairResult { token, device: device_id, error: String::new() })
        }

        /// A request that timed out or whose connection closed.
        pub fn drop_request(&self, id: u64) {
            self.lock().pending.retain(|(r, _)| r.id != id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_read_well_and_compare_loosely() {
        let code = new_code().unwrap();
        assert_eq!(code.len(), 9);
        assert!(looks_like_code(&code));
        assert!(looks_like_code(&code.to_lowercase().replace('-', " ")));
        assert_eq!(normalize_code(" abcd-efgh "), "ABCDEFGH");
        assert!(!looks_like_code("0123456789abcdef0123456789abcdef"), "a token is not a code");
        assert!(!looks_like_code("ABCD-EFG0"), "0 is not in the alphabet");
    }

    #[test]
    fn a_pairing_link_reads_back() {
        let link = pair_link("ws://100.101.102.103:7840/", "ABCD-EFGH", "");
        assert_eq!(parse_pair_link(&link), Some(("ws://100.101.102.103:7840/".into(), "ABCD-EFGH".into())));
        assert_eq!(parse_pair_link(&format!("  {link}\n")).map(|(_, code)| code), Some("ABCD-EFGH".into()));
        assert_eq!(parse_pair_link("ORBIT://pair/?code=WXYZ-2345&host=ws%3A%2F%2Fh%3A1%2F"), Some(("ws://h:1/".into(), "WXYZ-2345".into())));
        assert_eq!(parse_pair_link("ws://100.101.102.103:7840/"), None);
        assert_eq!(parse_pair_link("orbit://thread/thr_1"), None);
        assert_eq!(parse_pair_link("orbit://pair?host=ws://h:1/"), None, "no code");
        assert_eq!(parse_pair_link("orbit://pair?host=%ZZ&code=A"), None, "a broken escape");
    }

    #[test]
    fn tailscale_serve_gives_pairing_links_a_wss_name() {
        // Served: what Tailscale forwards to, and the name links carry.
        assert_eq!(serve_target("100.101.102.103:7840").as_deref(), Some("100.101.102.103:7840"));
        assert_eq!(serve_target("0.0.0.0:7840").as_deref(), Some("127.0.0.1:7840"));
        assert_eq!(serve_target("nonsense"), None);
        assert_eq!(serve_url("studio.tail1234.ts.net"), "wss://studio.tail1234.ts.net:8443/");
        let mut status = orbit_proto::ShareStatus {
            listen: "100.101.102.103:7840".into(),
            addresses: vec![orbit_proto::ShareAddress { ip: "100.101.102.103".into(), label: "Tailscale".into(), encrypted: true }],
            ..Default::default()
        };
        assert_eq!(pair_host(&status).as_deref(), Some("ws://100.101.102.103:7840/"));
        status.serve_url = serve_url("studio.tail1234.ts.net");
        assert_eq!(pair_host(&status).as_deref(), Some("wss://studio.tail1234.ts.net:8443/"));
        let key = crate::noise::to_hex(&[7; 32]);
        let link = pair_link(&pair_host(&status).unwrap(), "ABCD-EFGH", &key);
        assert_eq!(parse_pair_link(&link), Some((format!("wss://studio.tail1234.ts.net:8443/#key={key}"), "ABCD-EFGH".into())));
    }

    #[test]
    fn both_sides_derive_the_same_digits() {
        let a = verify_digits("ABCD-EFGH", "c1", "h1", b"hash");
        assert_eq!(a, verify_digits("abcdefgh", "c1", "h1", b"hash"));
        assert_ne!(a, verify_digits("ABCD-EFGH", "c2", "h1", b"hash"));
        assert_ne!(a, verify_digits("ABCD-EFGH", "c1", "h1", b"another handshake"));
        assert_eq!(a.len(), 7);
    }

    #[test]
    fn pairing_links_carry_the_address_the_code_and_the_key() {
        let key = crate::noise::to_hex(&[7; 32]);
        let link = pair_link("ws://100.101.102.103:7840/", "ABCD-EFGH", &key);
        assert!(link.starts_with("orbit://pair?host=ws%3A%2F%2F"), "{link}");
        assert!(link.ends_with(&format!("&key={key}")), "{link}");
        let (url, code) = parse_pair_link(&format!("  {link}\n")).unwrap();
        assert_eq!(code, "ABCD-EFGH");
        assert_eq!(url, format!("ws://100.101.102.103:7840/#key={key}"));
        assert_eq!(crate::noise::split_key(&url).1, Some([7; 32]));
        // Without a key (an older host): the address alone.
        let old = pair_link("ws://h:1/", "ABCD-EFGH", "");
        assert!(!old.contains("key="));
        assert_eq!(parse_pair_link(&old), Some(("ws://h:1/".into(), "ABCD-EFGH".into())));
        assert_eq!(parse_pair_link("orbit://pair?host=ws://h:1/"), None);
        assert_eq!(parse_pair_link("orbit://thread/thr_1"), None);
    }

    #[test]
    fn tokens_are_kept_as_digests() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = ShareFile { enabled: true, listen: "127.0.0.1:7840".into(), ..Default::default() };
        file.devices.push(DeviceRecord { id: "d1".into(), name: "Laptop".into(), token_sha256: sha256_hex(b"secret"), ..Default::default() });
        file.save(dir.path()).unwrap();
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(!text.contains("\"secret\""));
        let back = ShareFile::load(dir.path());
        assert_eq!(back.device_for("secret").map(|d| d.name.as_str()), Some("Laptop"));
        assert!(back.device_for("wrong").is_none());
    }
}
