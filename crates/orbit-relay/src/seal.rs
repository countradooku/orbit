//! End-to-end sealing between a host and one paired device.
//!
//! When a device registers for push, it gives the host (over the paired,
//! authenticated connection) a fresh random 32-byte [`PushKey`]. Only the
//! two of them ever hold it; the relay and Apple's or Google's push
//! services see sealed blobs only.
//!
//! Each direction has its own key, derived with HKDF-SHA256, so a blob the
//! host sealed for the device can never be replayed back to the host as an
//! answer. A blob is `version (1) | nonce (12) | ciphertext | tag (16)`,
//! with a random nonce per blob, and is bound to a context (the device id)
//! as additional data: a blob sealed for one device does not open as
//! another's.

use base64::Engine as _;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};

/// Bytes in a [`PushKey`].
pub const KEY_LEN: usize = 32;
const VERSION: u8 = 1;
const SALT: &[u8] = b"orbit-push-v1";
/// The smallest blob: version, nonce and tag.
const OVERHEAD: usize = 1 + NONCE_LEN + 16;

/// Which way a blob travels; each way has its own key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Notifications, Live Activity states and glances.
    ToDevice,
    /// Answers from a notification's actions, through the relay.
    ToHost,
}

impl Direction {
    fn label(self) -> &'static [u8] {
        match self {
            Direction::ToDevice => b"orbit-push host to device",
            Direction::ToHost => b"orbit-push device to host",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SealError {
    /// Not a blob this version seals (too short, another version).
    Malformed,
    /// The wrong key or context, or the blob was altered.
    Forged,
    /// Not valid base64.
    Encoding,
    /// The operating system had no random bytes.
    Random,
}

impl std::fmt::Display for SealError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SealError::Malformed => "not a sealed push payload",
            SealError::Forged => "the payload doesn't open with this device's key",
            SealError::Encoding => "the payload isn't valid base64",
            SealError::Random => "no random bytes",
        })
    }
}

impl std::error::Error for SealError {}

/// The secret a device shares with one host.
#[derive(Clone, PartialEq, Eq)]
pub struct PushKey([u8; KEY_LEN]);

impl std::fmt::Debug for PushKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PushKey(…)")
    }
}

impl PushKey {
    /// A fresh random key (the device makes one per host).
    pub fn generate() -> Result<Self, SealError> {
        let mut key = [0u8; KEY_LEN];
        SystemRandom::new().fill(&mut key).map_err(|_| SealError::Random)?;
        Ok(Self(key))
    }

    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    /// URL-safe base64 without padding, as registrations and the keychain
    /// keep it.
    pub fn to_base64(&self) -> String {
        b64(&self.0)
    }

    pub fn from_base64(text: &str) -> Result<Self, SealError> {
        let bytes = unb64(text)?;
        let bytes: [u8; KEY_LEN] = bytes.try_into().map_err(|_| SealError::Malformed)?;
        Ok(Self(bytes))
    }

    fn aead(&self, direction: Direction) -> LessSafeKey {
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, SALT).extract(&self.0);
        let info = [direction.label()];
        let okm = prk.expand(&info, &CHACHA20_POLY1305).expect("one block of output");
        LessSafeKey::new(UnboundKey::from(okm))
    }

    /// Seals `plaintext` for the other side, bound to `context`.
    pub fn seal(&self, direction: Direction, context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, SealError> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).map_err(|_| SealError::Random)?;
        let mut out = Vec::with_capacity(OVERHEAD + plaintext.len());
        out.push(VERSION);
        out.extend_from_slice(&nonce);
        let mut body = plaintext.to_vec();
        self.aead(direction)
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(context), &mut body)
            .map_err(|_| SealError::Malformed)?;
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Opens a blob the other side sealed with `context`.
    pub fn open(&self, direction: Direction, context: &[u8], sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        if sealed.len() < OVERHEAD || sealed[0] != VERSION {
            return Err(SealError::Malformed);
        }
        let nonce: [u8; NONCE_LEN] = sealed[1..1 + NONCE_LEN].try_into().map_err(|_| SealError::Malformed)?;
        let mut body = sealed[1 + NONCE_LEN..].to_vec();
        let plain = self
            .aead(direction)
            .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(context), &mut body)
            .map_err(|_| SealError::Forged)?;
        Ok(plain.to_vec())
    }

    /// [`seal`](Self::seal), as URL-safe base64 (what push payloads carry).
    pub fn seal_text(&self, direction: Direction, context: &[u8], plaintext: &[u8]) -> Result<String, SealError> {
        self.seal(direction, context, plaintext).map(|b| b64(&b))
    }

    /// [`open`](Self::open) from URL-safe base64.
    pub fn open_text(&self, direction: Direction, context: &[u8], sealed: &str) -> Result<Vec<u8>, SealError> {
        self.open(direction, context, &unb64(sealed)?)
    }
}

/// URL-safe base64 without padding.
pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Reads URL-safe or standard base64, padded or not.
pub fn unb64(text: &str) -> Result<Vec<u8>, SealError> {
    let text = text.trim().trim_end_matches('=');
    let normalized: String = text
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(normalized).map_err(|_| SealError::Encoding)
}

/// `n` random bytes as URL-safe base64 (ids and capabilities).
pub fn random_id(n: usize) -> Result<String, SealError> {
    let mut bytes = vec![0u8; n];
    SystemRandom::new().fill(&mut bytes).map_err(|_| SealError::Random)?;
    Ok(b64(&bytes))
}

/// Hex SHA-256 (how the relay keeps host tokens).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_each_way() {
        let key = PushKey::generate().unwrap();
        let blob = key.seal(Direction::ToDevice, b"dev1", b"hello").unwrap();
        assert_eq!(key.open(Direction::ToDevice, b"dev1", &blob).unwrap(), b"hello");
        let back = key.seal_text(Direction::ToHost, b"dev1", b"yes").unwrap();
        assert_eq!(key.open_text(Direction::ToHost, b"dev1", &back).unwrap(), b"yes");
    }

    #[test]
    fn a_blob_opens_only_where_it_was_sealed_for() {
        let key = PushKey::generate().unwrap();
        let other = PushKey::generate().unwrap();
        let blob = key.seal(Direction::ToDevice, b"dev1", b"secret").unwrap();
        // Another key, another device, the other direction: all refused.
        assert_eq!(other.open(Direction::ToDevice, b"dev1", &blob), Err(SealError::Forged));
        assert_eq!(key.open(Direction::ToDevice, b"dev2", &blob), Err(SealError::Forged));
        assert_eq!(key.open(Direction::ToHost, b"dev1", &blob), Err(SealError::Forged));
        // A flipped bit anywhere.
        for i in 1..blob.len() {
            let mut bad = blob.clone();
            bad[i] ^= 1;
            assert!(key.open(Direction::ToDevice, b"dev1", &bad).is_err(), "byte {i}");
        }
        assert_eq!(key.open(Direction::ToDevice, b"dev1", &blob[..10]), Err(SealError::Malformed));
        let mut v2 = blob.clone();
        v2[0] = 2;
        assert_eq!(key.open(Direction::ToDevice, b"dev1", &v2), Err(SealError::Malformed));
    }

    #[test]
    fn nonces_differ_and_the_plaintext_does_not_show() {
        let key = PushKey::generate().unwrap();
        let a = key.seal(Direction::ToDevice, b"d", b"approve rm -rf").unwrap();
        let b = key.seal(Direction::ToDevice, b"d", b"approve rm -rf").unwrap();
        assert_ne!(a, b);
        assert!(!a.windows(7).any(|w| w == b"approve"));
    }

    #[test]
    fn keys_and_base64_round_trip() {
        let key = PushKey::generate().unwrap();
        assert_eq!(PushKey::from_base64(&key.to_base64()).unwrap(), key);
        assert_eq!(PushKey::from_base64("abc"), Err(SealError::Malformed));
        assert_eq!(unb64("a+/="), unb64("a-_"));
        assert_eq!(format!("{key:?}"), "PushKey(…)");
        assert_ne!(random_id(16).unwrap(), random_id(16).unwrap());
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
