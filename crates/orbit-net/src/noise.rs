//! The encrypted transport of a shared host: Noise XX
//! (`Noise_XX_25519_ChaChaPoly_BLAKE2s`) over the WebSocket link.
//!
//! A shared host's network listener (see [`crate::share`]) speaks only
//! this. The host has a long-lived static key ([`HostKey`], in
//! `<data>/share-key`, owner-only); its public half goes into the pairing
//! link and QR code (`orbit://pair?host=…&code=…&key=…`) and the client
//! pins it: a direct host's address carries it as `ws://ip:port/#key=<hex>`
//! ([`with_key`], [`split_key`]), so every later connection refuses a
//! computer with another key before sending anything.
//!
//! A device pairing from a typed address and code, without the key, learns
//! the key in the handshake. The six digits both screens show are derived
//! from the code, both nonces **and the handshake hash** (see
//! [`crate::share::verify_digits`]): someone in the middle has two
//! different handshakes, so the digits differ and the user refuses.
//!
//! The exchange, one WebSocket message each:
//!
//! ```text
//! client → host   MAGIC ‖ -> e
//! host → client   <- e, ee, s, es
//! client → host   -> s, se
//! ```
//!
//! After it, every frame of the link is encrypted: one WebSocket message per
//! frame, holding the frame cut into Noise messages of up to 65,519 bytes of
//! plaintext, each prefixed by its length (`u16`, big endian). Each
//! direction counts its own nonces, so the reading and writing halves of a
//! connection work independently ([`snow::StatelessTransportState`]).
//!
//! The client's static key is random per connection: devices are
//! identified by their token, which now travels encrypted.
//!
//! Everything here is sans-IO; the server and the client move the bytes.

use std::io;
use std::path::Path;
use std::sync::Arc;

use snow::{Builder, HandshakeState, StatelessTransportState, params::NoiseParams};

/// The Noise protocol name.
pub const PATTERN: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
/// Prefixes the client's first message, so a host tells an encrypting
/// client from an older plain one at once.
pub const MAGIC: &[u8] = b"ORBIT/NOISE1\n";
/// Mixed into the handshake: both sides must agree on what they speak.
const PROLOGUE: &[u8] = b"orbit share v1";
/// The host's key file in its data folder.
pub const KEY_FILE: &str = "share-key";
/// Largest Noise message, and the plaintext that fits in one.
const MAX_MESSAGE: usize = 65_535;
const TAG: usize = 16;
const MAX_CHUNK: usize = MAX_MESSAGE - TAG;
/// What the `#key=` fragment of a direct host's address is called.
const KEY_PARAM: &str = "#key=";

fn params() -> NoiseParams {
    PATTERN.parse().expect("a valid Noise pattern")
}

fn noise_err(e: snow::Error) -> String {
    format!("The encrypted handshake failed ({e}).")
}

/// A Curve25519 public key, 32 bytes.
pub type PublicKey = [u8; 32];

/// A host's static key pair.
#[derive(Clone)]
pub struct HostKey {
    private: [u8; 32],
    pub public: PublicKey,
}

impl std::fmt::Debug for HostKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostKey").field("public", &to_hex(&self.public)).finish_non_exhaustive()
    }
}

impl HostKey {
    /// A fresh key pair.
    pub fn generate() -> io::Result<Self> {
        let pair = Builder::new(params()).generate_keypair().map_err(|e| io::Error::other(e.to_string()))?;
        let mut private = [0u8; 32];
        let mut public = [0u8; 32];
        private.copy_from_slice(&pair.private);
        public.copy_from_slice(&pair.public);
        Ok(Self { private, public })
    }

    /// The key in `<data_dir>/share-key`, made (owner-only) the first time.
    /// A damaged file is replaced: devices paired with the old key must
    /// pair again, and say so.
    pub fn load_or_create(data_dir: &Path) -> io::Result<Self> {
        let path = data_dir.join(KEY_FILE);
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Some(key) = Self::parse(&text)
        {
            return Ok(key);
        }
        let key = Self::generate()?;
        std::fs::create_dir_all(data_dir)?;
        crate::endpoint::write_private(&path, &format!("{}\n{}\n", to_hex(&key.private), to_hex(&key.public)))?;
        Ok(key)
    }

    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        let private = parse_key(lines.next()?)?;
        let public = parse_key(lines.next()?)?;
        Some(Self { private, public })
    }

    /// The public key as hex, as the pairing link carries it.
    pub fn public_hex(&self) -> String {
        to_hex(&self.public)
    }
}

/// `bytes` as lower-case hex.
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A 32-byte key written as 64 hex digits.
pub fn parse_key(text: &str) -> Option<PublicKey> {
    let text = text.trim();
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (ix, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[ix * 2..ix * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// A key as people compare it: the first 16 bytes of its SHA-256 in groups
/// of four hex digits (`a1b2 c3d4 …`).
pub fn fingerprint(key: &PublicKey) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(key);
    let hex = to_hex(&digest[..16]);
    hex.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect::<Vec<_>>().join(" ")
}

/// A direct host's address with its pinned key: `ws://ip:port/#key=<hex>`.
pub fn with_key(url: &str, key: &str) -> String {
    let (base, _) = split_key(url);
    if key.trim().is_empty() { base.to_owned() } else { format!("{base}{KEY_PARAM}{}", key.trim().to_ascii_lowercase()) }
}

/// The address without its key, and the key it pins (if it pins a valid
/// one). An address with a damaged key pins an impossible one, so it never
/// falls back to plain text: [`Some`] of all zeros.
pub fn split_key(url: &str) -> (&str, Option<PublicKey>) {
    match url.find(KEY_PARAM) {
        Some(ix) => (&url[..ix], Some(parse_key(&url[ix + KEY_PARAM.len()..]).unwrap_or([0; 32]))),
        None => (url, None),
    }
}

/// What a client checks the host's key against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pin {
    /// Only this key (a host paired before, or a pairing link's).
    Key(PublicKey),
    /// Any key, learned now: pairing from a typed address, where the six
    /// digits bind the handshake.
    Learn,
}

/// The client's side of the handshake.
pub struct Initiator {
    state: HandshakeState,
    pin: Pin,
}

/// The finished handshake.
pub struct Established {
    pub send: SendHalf,
    pub recv: RecvHalf,
    /// The other side's static key.
    pub remote: PublicKey,
    /// Both sides have the same one; a man in the middle doesn't.
    pub handshake_hash: Vec<u8>,
}

impl Initiator {
    /// Starts a handshake: the first message to send.
    pub fn start(pin: Pin) -> Result<(Self, Vec<u8>), String> {
        let own = HostKey::generate().map_err(|e| e.to_string())?;
        let mut state = Builder::new(params())
            .local_private_key(&own.private)
            .and_then(|b| b.prologue(PROLOGUE))
            .and_then(|b| b.build_initiator())
            .map_err(noise_err)?;
        let mut buf = vec![0u8; MAX_MESSAGE];
        let n = state.write_message(&[], &mut buf).map_err(noise_err)?;
        let mut first = Vec::with_capacity(MAGIC.len() + n);
        first.extend_from_slice(MAGIC);
        first.extend_from_slice(&buf[..n]);
        Ok((Self { state, pin }, first))
    }

    /// Reads the host's answer: the last message to send, and the session.
    /// Refuses a host whose key isn't the pinned one before anything else
    /// is sent.
    pub fn finish(mut self, second: &[u8]) -> Result<(Vec<u8>, Established), String> {
        let mut payload = vec![0u8; MAX_MESSAGE];
        self.state.read_message(second, &mut payload).map_err(noise_err)?;
        let remote: PublicKey = self
            .state
            .get_remote_static()
            .and_then(|k| k.try_into().ok())
            .ok_or("The host sent no key.")?;
        if let Pin::Key(pinned) = self.pin
            && !constant_eq(&pinned, &remote)
        {
            return Err(format!(
                "That computer’s key ({}) isn’t the one this device paired with ({}). It may be another computer on this address; pair it again only if you trust it.",
                fingerprint(&remote),
                fingerprint(&pinned)
            ));
        }
        let mut buf = vec![0u8; MAX_MESSAGE];
        let n = self.state.write_message(&[], &mut buf).map_err(noise_err)?;
        buf.truncate(n);
        let established = established(self.state, remote)?;
        Ok((buf, established))
    }
}

/// The host's side of the handshake.
pub struct Responder {
    state: HandshakeState,
}

impl Responder {
    /// Whether a client's first frame starts an encrypted handshake.
    pub fn is_handshake(first: &[u8]) -> bool {
        first.starts_with(MAGIC)
    }

    /// Reads the client's first message (with [`MAGIC`]): the answer to
    /// send.
    pub fn answer(key: &HostKey, first: &[u8]) -> Result<(Self, Vec<u8>), String> {
        let message = first.strip_prefix(MAGIC).ok_or("not an encrypted handshake")?;
        let mut state = Builder::new(params())
            .local_private_key(&key.private)
            .and_then(|b| b.prologue(PROLOGUE))
            .and_then(|b| b.build_responder())
            .map_err(noise_err)?;
        let mut payload = vec![0u8; MAX_MESSAGE];
        state.read_message(message, &mut payload).map_err(noise_err)?;
        let mut buf = vec![0u8; MAX_MESSAGE];
        let n = state.write_message(&[], &mut buf).map_err(noise_err)?;
        buf.truncate(n);
        Ok((Self { state }, buf))
    }

    /// Reads the client's last message: the session.
    pub fn finish(mut self, third: &[u8]) -> Result<Established, String> {
        let mut payload = vec![0u8; MAX_MESSAGE];
        self.state.read_message(third, &mut payload).map_err(noise_err)?;
        let remote: PublicKey = self
            .state
            .get_remote_static()
            .and_then(|k| k.try_into().ok())
            .ok_or("The client sent no key.")?;
        established(self.state, remote)
    }
}

fn established(state: HandshakeState, remote: PublicKey) -> Result<Established, String> {
    let handshake_hash = state.get_handshake_hash().to_vec();
    let transport = Arc::new(state.into_stateless_transport_mode().map_err(noise_err)?);
    Ok(Established {
        send: SendHalf { state: transport.clone(), nonce: 0, buf: vec![0u8; MAX_MESSAGE] },
        recv: RecvHalf { state: transport, nonce: 0, buf: vec![0u8; MAX_MESSAGE] },
        remote,
        handshake_hash,
    })
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Encrypts the frames one side sends.
pub struct SendHalf {
    state: Arc<StatelessTransportState>,
    nonce: u64,
    buf: Vec<u8>,
}

/// Decrypts the frames one side receives, in order.
pub struct RecvHalf {
    state: Arc<StatelessTransportState>,
    nonce: u64,
    buf: Vec<u8>,
}

impl SendHalf {
    /// One frame, sealed: one WebSocket message.
    pub fn seal(&mut self, frame: &[u8]) -> Result<Vec<u8>, String> {
        let chunks = frame.len().div_ceil(MAX_CHUNK).max(1);
        let mut out = Vec::with_capacity(frame.len() + chunks * (TAG + 2));
        let mut rest = frame;
        loop {
            let (chunk, tail) = rest.split_at(rest.len().min(MAX_CHUNK));
            let n = self.state.write_message(self.nonce, chunk, &mut self.buf).map_err(|e| e.to_string())?;
            self.nonce += 1;
            out.extend_from_slice(&(n as u16).to_be_bytes());
            out.extend_from_slice(&self.buf[..n]);
            rest = tail;
            if rest.is_empty() {
                return Ok(out);
            }
        }
    }
}

impl RecvHalf {
    /// One WebSocket message, opened. Anything altered, replayed, dropped
    /// or reordered fails: the connection must end.
    pub fn open(&mut self, message: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(message.len());
        let mut rest = message;
        if rest.is_empty() {
            return Err("an empty encrypted message".into());
        }
        while !rest.is_empty() {
            if rest.len() < 2 {
                return Err("a cut encrypted message".into());
            }
            let len = u16::from_be_bytes([rest[0], rest[1]]) as usize;
            let body = rest.get(2..2 + len).ok_or("a cut encrypted message")?;
            let n = self
                .state
                .read_message(self.nonce, body, &mut self.buf)
                .map_err(|_| "A message failed to decrypt: the connection was tampered with or broke.".to_owned())?;
            self.nonce += 1;
            out.extend_from_slice(&self.buf[..n]);
            rest = &rest[2 + len..];
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handshake(host: &HostKey, pin: Pin) -> Result<(Established, Established), String> {
        let (initiator, first) = Initiator::start(pin)?;
        assert!(Responder::is_handshake(&first));
        let (responder, second) = Responder::answer(host, &first)?;
        let (third, client) = initiator.finish(&second)?;
        let server = responder.finish(&third)?;
        Ok((client, server))
    }

    #[test]
    fn both_sides_agree_and_frames_round_trip() {
        let host = HostKey::generate().unwrap();
        let (mut client, mut server) = handshake(&host, Pin::Key(host.public)).unwrap();
        assert_eq!(client.remote, host.public);
        assert_eq!(client.handshake_hash, server.handshake_hash);
        let big: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        for frame in [&b"hello"[..], &[][..], &big[..], &vec![1u8; MAX_CHUNK][..], &vec![2u8; MAX_CHUNK + 1][..]] {
            let sealed = client.send.seal(frame).unwrap();
            if frame == b"hello" {
                assert!(!sealed.windows(5).any(|w| w == b"hello"), "sealed");
            }
            assert_eq!(server.recv.open(&sealed).unwrap(), frame);
            let back = server.send.seal(frame).unwrap();
            assert_eq!(client.recv.open(&back).unwrap(), frame);
        }
    }

    #[test]
    fn a_host_with_another_key_is_refused() {
        let host = HostKey::generate().unwrap();
        let other = HostKey::generate().unwrap();
        let err = handshake(&host, Pin::Key(other.public)).err().unwrap();
        assert!(err.contains("isn’t the one"), "{err}");
        // Learning accepts any key, and reports it.
        let (client, _) = handshake(&host, Pin::Learn).unwrap();
        assert_eq!(client.remote, host.public);
    }

    #[test]
    fn altered_replayed_or_reordered_messages_fail() {
        let host = HostKey::generate().unwrap();
        let (mut client, mut server) = handshake(&host, Pin::Learn).unwrap();
        let one = client.send.seal(b"one").unwrap();
        let two = client.send.seal(b"two").unwrap();
        let mut bent = one.clone();
        *bent.last_mut().unwrap() ^= 1;
        assert!(server.recv.open(&bent).is_err());
        // Reordered: the second message under the first nonce.
        let (mut client, mut server) = handshake(&host, Pin::Learn).unwrap();
        let first = client.send.seal(b"one").unwrap();
        let second = client.send.seal(b"two").unwrap();
        assert!(server.recv.open(&second).is_err());
        let _ = (first, one, two);
        // Replayed.
        let (mut client, mut server) = handshake(&host, Pin::Learn).unwrap();
        let first = client.send.seal(b"one").unwrap();
        assert_eq!(server.recv.open(&first).unwrap(), b"one");
        assert!(server.recv.open(&first).is_err());
        assert!(server.recv.open(&[]).is_err());
        assert!(server.recv.open(&[0, 40, 1]).is_err());
    }

    #[test]
    fn a_man_in_the_middle_has_another_handshake_hash() {
        // Mallory answers the client with her key and the host with hers:
        // two handshakes, two hashes, so the pairing digits differ.
        let host = HostKey::generate().unwrap();
        let mallory = HostKey::generate().unwrap();
        let (to_client, _) = handshake(&mallory, Pin::Learn).unwrap();
        let (_, at_host) = handshake(&host, Pin::Learn).unwrap();
        assert_ne!(to_client.handshake_hash, at_host.handshake_hash);
    }

    #[test]
    fn the_key_is_kept_owner_only_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let first = HostKey::load_or_create(dir.path()).unwrap();
        let again = HostKey::load_or_create(dir.path()).unwrap();
        assert_eq!(first.public, again.public);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.path().join(KEY_FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "owner-only");
        }
        std::fs::write(dir.path().join(KEY_FILE), "garbage").unwrap();
        let fresh = HostKey::load_or_create(dir.path()).unwrap();
        assert_ne!(fresh.public, first.public);
    }

    #[test]
    fn addresses_carry_the_pinned_key() {
        let key = to_hex(&[0xab; 32]);
        let url = with_key("ws://100.1.2.3:7840/", &key);
        assert_eq!(url, format!("ws://100.1.2.3:7840/#key={key}"));
        assert_eq!(split_key(&url), ("ws://100.1.2.3:7840/", Some([0xab; 32])));
        assert_eq!(with_key(&url, &key), url, "replaces, never doubles");
        assert_eq!(split_key("ws://h:1/"), ("ws://h:1/", None));
        // A damaged key never means plain text.
        assert_eq!(split_key("ws://h:1/#key=zz"), ("ws://h:1/", Some([0; 32])));
        assert_eq!(fingerprint(&[0xab; 32]).split(' ').count(), 8);
        assert_eq!(parse_key(&key.to_uppercase()), Some([0xab; 32]));
    }
}
