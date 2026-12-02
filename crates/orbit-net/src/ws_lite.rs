//! A small WebSocket client transport (RFC 6455) for [`crate::RemoteClient`].
//!
//! The handshake is sockudo-ws's; framing is done here. sockudo-ws's stream
//! type calibrates `quanta`'s TSC clock on first use, which blocks for up
//! to 200 ms on some machines: invisible in a long-lived app, but most of a
//! CLI call's run time. A client needs little of what that stream offers
//! (binary messages, ping replies, close), so it is done directly.
//!
//! `wss://` goes through TLS (rustls with the system's certificates): a
//! shared host that Tailscale serves has a `*.ts.net` name with a real
//! certificate. Orbit's own encryption (Noise) still runs inside it.

use std::sync::{Arc, OnceLock};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

type ReadHalf = Box<dyn AsyncRead + Send + Unpin>;
type WriteHalf = Box<dyn AsyncWrite + Send + Unpin>;

/// Largest message accepted, as on the server.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// What the reader hands back.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Incoming {
    Binary(Bytes),
    Ping(Bytes),
    Close,
}

pub(crate) struct Reader {
    stream: ReadHalf,
    buf: BytesMut,
    /// A fragmented message being assembled.
    partial: Option<BytesMut>,
}

pub(crate) struct Writer {
    stream: WriteHalf,
    out: Vec<u8>,
}

/// Where a `ws://` or `wss://` URL points.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Target<'a> {
    pub secure: bool,
    /// `host:port` as the URL gives it (the `Host` header).
    pub authority: &'a str,
    /// The host name or IP, without brackets.
    pub host: &'a str,
    /// What to connect to: the authority, with the scheme's port when it
    /// gives none.
    pub dial: String,
    pub path: &'a str,
}

/// Splits a `ws://` or `wss://` URL.
pub(crate) fn target(url: &str) -> Result<Target<'_>, String> {
    let (secure, rest) = match (url.strip_prefix("wss://"), url.strip_prefix("ws://")) {
        (Some(rest), _) => (true, rest),
        (None, Some(rest)) => (false, rest),
        _ => return Err(format!("unsupported URL {url} (use ws:// or wss://)")),
    };
    let (authority, path) = match rest.find('/') {
        Some(ix) => (&rest[..ix], &rest[ix..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        // `[::1]` alone has colons but no port.
        Some((h, p)) if p.parse::<u16>().is_ok() && !authority.ends_with(']') => (h, Some(p)),
        _ => (authority, None),
    };
    let host = host.trim_matches(['[', ']']);
    if host.is_empty() {
        return Err(format!("no host in {url}"));
    }
    let dial = match port {
        Some(_) => authority.to_owned(),
        None if host.contains(':') => format!("[{host}]:{}", if secure { 443 } else { 80 }),
        None => format!("{host}:{}", if secure { 443 } else { 80 }),
    };
    Ok(Target { secure, authority, host, dial, path })
}

/// The TLS settings for `wss://`: the system's certificates.
fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            for cert in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(cert);
            }
            if roots.is_empty() {
                return Err("Couldn’t load the system’s certificates for a wss:// address.".to_owned());
            }
            client_config(roots)
        })
        .clone()
}

/// TLS settings that trust `roots`.
fn client_config(roots: rustls::RootCertStore) -> Result<Arc<rustls::ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Connects to `ws://host:port/path` or `wss://…` and completes the
/// upgrade.
pub(crate) async fn connect(url: &str, protocol: &str) -> Result<(Reader, Writer), String> {
    let tls = if url.starts_with("wss://") { Some(tls_config()?) } else { None };
    connect_with(url, protocol, tls).await
}

/// [`connect`], with the TLS settings for `wss://` given.
async fn connect_with(url: &str, protocol: &str, tls: Option<Arc<rustls::ClientConfig>>) -> Result<(Reader, Writer), String> {
    let target = target(url)?;
    let stream = match target.dial.parse::<std::net::SocketAddr>() {
        // An IP needs no resolver round trip.
        Ok(addr) => TcpStream::connect(addr).await,
        Err(_) => TcpStream::connect(&target.dial).await,
    }
    .map_err(|e| e.to_string())?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    if !target.secure {
        return upgrade(stream, &target, protocol).await;
    }
    let tls = tls.ok_or("a wss:// address needs TLS settings")?;
    let name = rustls::pki_types::ServerName::try_from(target.host.to_owned())
        .map_err(|_| format!("“{}” is not a valid host name.", target.host))?;
    let stream = tokio_rustls::TlsConnector::from(tls)
        .connect(name, stream)
        .await
        .map_err(|e| format!("The secure connection to {} failed: {e}", target.host))?;
    upgrade(stream, &target, protocol).await
}

/// The WebSocket upgrade on a connected stream.
async fn upgrade<S>(mut stream: S, target: &Target<'_>, protocol: &str) -> Result<(Reader, Writer), String>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let handshake = sockudo_ws::handshake::client_handshake(&mut stream, target.authority, target.path, Some(protocol))
        .await
        .map_err(|e| e.to_string())?;
    let (read, write) = tokio::io::split(stream);
    let mut buf = BytesMut::with_capacity(16 * 1024);
    if let Some(leftover) = handshake.leftover {
        buf.extend_from_slice(&leftover);
    }
    Ok((Reader { stream: Box::new(read), buf, partial: None }, Writer { stream: Box::new(write), out: Vec::with_capacity(1024) }))
}

impl Reader {
    /// The next message. Cancel-safe: partial frames stay buffered.
    pub(crate) async fn next(&mut self) -> Result<Incoming, String> {
        loop {
            if let Some(incoming) = self.parse()? {
                return Ok(incoming);
            }
            let n = self.stream.read_buf(&mut self.buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Ok(Incoming::Close);
            }
        }
    }

    /// Takes one complete message out of the buffer, if there is one.
    fn parse(&mut self) -> Result<Option<Incoming>, String> {
        loop {
            let Some((fin, opcode, payload)) = take_frame(&mut self.buf)? else { return Ok(None) };
            match opcode {
                0x2 | 0x1 if fin && self.partial.is_none() => return Ok(Some(Incoming::Binary(payload))),
                0x2 | 0x1 => {
                    if self.partial.is_some() {
                        return Err("a new message started inside a fragmented one".into());
                    }
                    self.partial = Some(BytesMut::from(&payload[..]));
                }
                0x0 => {
                    let partial = self.partial.as_mut().ok_or("a continuation frame without a message")?;
                    if partial.len() + payload.len() > MAX_MESSAGE {
                        return Err("message too large".into());
                    }
                    partial.extend_from_slice(&payload);
                    if fin {
                        return Ok(Some(Incoming::Binary(self.partial.take().unwrap().freeze())));
                    }
                }
                0x8 => return Ok(Some(Incoming::Close)),
                0x9 => return Ok(Some(Incoming::Ping(payload))),
                0xA => {}
                other => return Err(format!("unknown frame opcode {other}")),
            }
        }
    }
}

/// One frame from the front of `buf`: (fin, opcode, unmasked payload).
fn take_frame(buf: &mut BytesMut) -> Result<Option<(bool, u8, Bytes)>, String> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let (b0, b1) = (buf[0], buf[1]);
    let masked = b1 & 0x80 != 0;
    let (len, header) = match b1 & 0x7f {
        126 if buf.len() >= 4 => (u16::from_be_bytes([buf[2], buf[3]]) as u64, 4),
        127 if buf.len() >= 10 => (u64::from_be_bytes(buf[2..10].try_into().unwrap()), 10),
        126 | 127 => return Ok(None),
        n => (n as u64, 2),
    };
    if len > MAX_MESSAGE as u64 {
        return Err("message too large".into());
    }
    let mask_len = if masked { 4 } else { 0 };
    let total = header + mask_len + len as usize;
    if buf.len() < total {
        buf.reserve(total - buf.len());
        return Ok(None);
    }
    let mask: Option<[u8; 4]> = masked.then(|| buf[header..header + 4].try_into().unwrap());
    buf.advance(header + mask_len);
    let mut payload = buf.split_to(len as usize);
    if let Some(mask) = mask {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
    }
    Ok(Some((b0 & 0x80 != 0, b0 & 0x0f, payload.freeze())))
}

impl Writer {
    pub(crate) async fn binary(&mut self, payload: &[u8]) -> Result<(), String> {
        self.frame(0x2, payload).await
    }

    pub(crate) async fn pong(&mut self, payload: &[u8]) -> Result<(), String> {
        self.frame(0xA, payload).await
    }

    pub(crate) async fn close(&mut self) {
        let _ = self.frame(0x8, &1000u16.to_be_bytes()).await;
        let _ = self.stream.shutdown().await;
    }

    /// Writes one final, masked frame (clients must mask, RFC 6455 §5.3).
    async fn frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        encode_frame(&mut self.out, opcode, payload, mask_key());
        let result = self.stream.write_all(&self.out).await.map_err(|e| e.to_string());
        self.out.clear();
        if self.out.capacity() > 1024 * 1024 {
            self.out.shrink_to(1024);
        }
        result
    }
}

fn encode_frame(out: &mut Vec<u8>, opcode: u8, payload: &[u8], mask: [u8; 4]) {
    out.put_u8(0x80 | opcode);
    match payload.len() {
        n if n < 126 => out.put_u8(0x80 | n as u8),
        n if n <= u16::MAX as usize => {
            out.put_u8(0x80 | 126);
            out.put_u16(n as u16);
        }
        n => {
            out.put_u8(0x80 | 127);
            out.put_u64(n as u64);
        }
    }
    out.extend_from_slice(&mask);
    let start = out.len();
    out.extend_from_slice(payload);
    for (i, byte) in out[start..].iter_mut().enumerate() {
        *byte ^= mask[i % 4];
    }
}

/// A fresh masking key from the OS-seeded hasher.
fn mask_key() -> [u8; 4] {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(0);
    (hasher.finish() as u32).to_le_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![(if fin { 0x80 } else { 0 }) | opcode];
        match payload.len() {
            n if n < 126 => out.push(n as u8),
            n if n <= 65535 => {
                out.push(126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                out.push(127);
                out.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn frames_round_trip_masked_and_in_every_length_class() {
        for len in [0usize, 5, 125, 126, 65_535, 65_536, 200_000] {
            let payload: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let mut out = Vec::new();
            encode_frame(&mut out, 0x2, &payload, [1, 2, 3, 4]);
            let mut buf = BytesMut::from(&out[..]);
            let (fin, opcode, back) = take_frame(&mut buf).unwrap().unwrap();
            assert!(fin && opcode == 2 && back == payload, "{len}");
            assert!(buf.is_empty());
        }
    }

    #[test]
    fn urls_name_their_host_port_and_path() {
        let t = target("wss://studio.tail1234.ts.net:8443/").unwrap();
        assert_eq!((t.secure, t.host, t.dial.as_str(), t.path), (true, "studio.tail1234.ts.net", "studio.tail1234.ts.net:8443", "/"));
        let t = target("wss://studio.tail1234.ts.net").unwrap();
        assert_eq!((t.authority, t.dial.as_str(), t.path), ("studio.tail1234.ts.net", "studio.tail1234.ts.net:443", "/"));
        let t = target("ws://100.64.0.7:7840/").unwrap();
        assert_eq!((t.secure, t.dial.as_str()), (false, "100.64.0.7:7840"));
        let t = target("ws://[fd7a:115c::1]:7840/x").unwrap();
        assert_eq!((t.host, t.dial.as_str(), t.path), ("fd7a:115c::1", "[fd7a:115c::1]:7840", "/x"));
        assert_eq!(target("wss://[::1]").unwrap().dial, "[::1]:443");
        assert!(target("http://example.com/").is_err());
        assert!(target("wss:///").is_err());
    }

    /// A `wss://` connection end to end: TLS with a certificate for
    /// `localhost` (trusted here as a root), the upgrade, and frames both
    /// ways inside it.
    #[test]
    fn wss_connects_through_tls_and_carries_frames() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let cert = rustls::pki_types::CertificateDer::from(include_bytes!("../tests/fixtures/localhost-cert.der").to_vec());
            let key = rustls::pki_types::PrivateKeyDer::Pkcs8(include_bytes!("../tests/fixtures/localhost-key.der").to_vec().into());
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let server = rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.clone()], key)
                .unwrap();
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut tls = acceptor.accept(tcp).await.unwrap();
                sockudo_ws::handshake::server_handshake(&mut tls).await.unwrap();
                tls.write_all(&server_frame(true, 2, b"hello over tls")).await.unwrap();
                // The client's masked frame, echoed back unmasked.
                let mut buf = BytesMut::new();
                loop {
                    if let Some((_, opcode, payload)) = take_frame(&mut buf).unwrap() {
                        tls.write_all(&server_frame(true, opcode, &payload)).await.unwrap();
                        break;
                    }
                    tls.read_buf(&mut buf).await.unwrap();
                }
                tls
            });
            let mut roots = rustls::RootCertStore::empty();
            roots.add(cert).unwrap();
            let url = format!("wss://localhost:{port}/");
            let (mut reader, mut writer) = connect_with(&url, "orbit.v1", Some(client_config(roots).unwrap())).await.unwrap();
            assert_eq!(reader.next().await.unwrap(), Incoming::Binary(Bytes::from_static(b"hello over tls")));
            writer.binary(b"and back").await.unwrap();
            assert_eq!(reader.next().await.unwrap(), Incoming::Binary(Bytes::from_static(b"and back")));
            // A certificate no root vouches for is refused.
            let untrusted = client_config(rustls::RootCertStore::empty()).unwrap();
            assert!(connect_with(&url, "orbit.v1", Some(untrusted)).await.is_err());
        });
    }

    #[test]
    fn partial_frames_wait_and_fragments_are_joined() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let client = TcpStream::connect(addr).await.unwrap();
            let (mut server, _) = listener.accept().await.unwrap();
            let (read, _write) = client.into_split();
            let mut reader = Reader { stream: Box::new(read), buf: BytesMut::new(), partial: None };
            let mut bytes = server_frame(false, 2, b"hel");
            bytes.extend(server_frame(true, 9, b"p"));
            bytes.extend(server_frame(true, 0, b"lo"));
            bytes.extend(server_frame(true, 2, &vec![7u8; 70_000]));
            bytes.extend(server_frame(true, 8, &[3, 232]));
            // Dribble it in two pieces cut inside a header.
            server.write_all(&bytes[..4]).await.unwrap();
            let rest = bytes[4..].to_vec();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                server.write_all(&rest).await.unwrap();
                server
            });
            assert_eq!(reader.next().await.unwrap(), Incoming::Ping(Bytes::from_static(b"p")));
            assert_eq!(reader.next().await.unwrap(), Incoming::Binary(Bytes::from_static(b"hello")));
            assert_eq!(reader.next().await.unwrap(), Incoming::Binary(Bytes::from(vec![7u8; 70_000])));
            assert_eq!(reader.next().await.unwrap(), Incoming::Close);
        });
    }
}
