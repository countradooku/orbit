//! MCP server sign-in for Codex (`mcpServer/oauth/login`).
//!
//! Codex answers the login request with the provider's authorization page
//! and listens for the browser's redirect on a loopback port of the machine
//! it runs on. The browser may be elsewhere (a phone, another computer
//! reaching this one), so the user pastes the address the browser ended
//! on and Orbit delivers it to Codex's listener itself. Before it does, the
//! address must be the redirect Codex asked for (same host, port and path)
//! carrying the same `state`, and that host must be a loopback one: a
//! pasted address never makes Orbit request anything else.

use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::super::McpUpdate;

/// The pieces of an `http://` address Orbit needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub host: String,
    pub port: u16,
    /// Path and query, starting with `/`.
    pub target: String,
}

impl Address {
    pub fn path(&self) -> &str {
        self.target.split(['?', '#']).next().unwrap_or("/")
    }

    pub fn query(&self, name: &str) -> Option<String> {
        let query = self.target.split_once('?')?.1.split('#').next()?;
        query.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(k) == name).then(|| decode(v))
        })
    }
}

/// Percent-decoding (and `+` as a space) of one query component.
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `http://host[:port]/path?query`. Only plain `http`: Codex's
/// listener is a loopback HTTP server.
pub fn parse_http(url: &str) -> Option<Address> {
    let rest = url.trim().strip_prefix("http://")?;
    let (authority, target) = match rest.find(['/', '?', '#']) {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return None;
    }
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (host, after) = v6.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if after.is_empty() => 80,
            None => return None,
        };
        (format!("[{host}]"), port)
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h.to_owned(), p.parse().ok()?),
            None => (authority.to_owned(), 80),
        }
    };
    if host.is_empty() {
        return None;
    }
    let target = if target.starts_with('/') { target.to_owned() } else { format!("/{target}") };
    Some(Address { host: host.to_ascii_lowercase(), port, target })
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]") || host.starts_with("127.")
}

/// A sign-in Codex started: where it waits for the browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub redirect: Address,
    pub state: String,
}

impl Pending {
    /// From the authorization page Codex returned: its `redirect_uri` and
    /// `state`. `None` when the page doesn't name them (then only a browser
    /// on Codex's machine can finish).
    pub fn of(authorization_url: &str) -> Option<Pending> {
        let query = authorization_url.split_once('?')?.1;
        let find = |name: &str| {
            query.split('&').find_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                (decode(k) == name).then(|| decode(v))
            })
        };
        let redirect = parse_http(&find("redirect_uri")?)?;
        Some(Pending { redirect, state: find("state")? })
    }

    /// The address to request for what the user pasted, or why not.
    pub fn callback(&self, pasted: &str) -> Result<Address, String> {
        let wrong = "That address isn’t from this sign-in. Paste the address your browser went to after you approved.";
        let address = parse_http(pasted).ok_or(wrong)?;
        let same_place = address.host == self.redirect.host && address.port == self.redirect.port && address.path() == self.redirect.path();
        if !same_place || address.query("state").as_deref() != Some(self.state.as_str()) {
            return Err(wrong.into());
        }
        if !is_loopback(&address.host) {
            return Err(format!("Codex takes this sign-in at {}. Finish it in a browser that can reach that address.", address.host));
        }
        if address.query("code").is_none() && address.query("error").is_none() {
            return Err("That address has no sign-in code. Paste the whole address, after you approved.".into());
        }
        Ok(address)
    }
}

/// Requests `address` from Codex's listener. `Ok` once it answered at all:
/// whether the sign-in worked arrives as `mcpServer/oauthLogin/completed`.
pub async fn deliver(address: &Address) -> Result<(), String> {
    let host = address.host.trim_start_matches('[').trim_end_matches(']').to_owned();
    let attempt = async {
        let mut stream = tokio::net::TcpStream::connect((host.as_str(), address.port)).await?;
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nUser-Agent: Orbit\r\n\r\n",
            address.target, address.host, address.port
        );
        stream.write_all(request.as_bytes()).await?;
        let mut head = [0u8; 12];
        let read = stream.read(&mut head).await?;
        Ok::<_, std::io::Error>(read > 0 && head.starts_with(b"HTTP/"))
    };
    match tokio::time::timeout(Duration::from_secs(10), attempt).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err("Codex’s sign-in listener gave no answer. Start the sign-in again.".into()),
        Ok(Err(e)) => Err(format!("Codex didn’t take the sign-in ({e}). Start the sign-in again.")),
        Err(_) => Err("Codex’s sign-in listener didn’t answer in time. Start the sign-in again.".into()),
    }
}

/// What an `mcpServer/startupStatus/updated` says about signing in.
pub fn startup_update(status: &str, error: Option<&str>, failure_reason: Option<&str>) -> Option<McpUpdate> {
    match status {
        "ready" => Some(McpUpdate::Connected),
        "failed" if failure_reason == Some("reauthenticationRequired") || error.is_some_and(|e| e.contains("mcp login")) => {
            Some(McpUpdate::Needed)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://auth.example.com/authorize?response_type=code&client_id=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A49152%2Fcallback&state=s%2B1&scope=read";

    #[test]
    fn the_listener_is_read_from_the_authorization_page() {
        let pending = Pending::of(PAGE).unwrap();
        assert_eq!(pending.redirect, Address { host: "127.0.0.1".into(), port: 49152, target: "/callback".into() });
        assert_eq!(pending.state, "s+1");
        assert!(Pending::of("https://auth.example.com/authorize?client_id=abc").is_none());
    }

    #[test]
    fn only_the_redirect_codex_asked_for_is_delivered() {
        let pending = Pending::of(PAGE).unwrap();
        let ok = pending.callback("http://127.0.0.1:49152/callback?code=xyz&state=s%2B1").unwrap();
        assert_eq!(ok.target, "/callback?code=xyz&state=s%2B1");
        let wrong_state = pending.callback("http://127.0.0.1:49152/callback?code=xyz&state=other");
        assert!(wrong_state.unwrap_err().contains("isn’t from this sign-in"));
        assert!(pending.callback("http://127.0.0.1:1234/callback?code=xyz&state=s%2B1").is_err(), "another port");
        assert!(pending.callback("http://127.0.0.1:49152/elsewhere?code=xyz&state=s%2B1").is_err(), "another path");
        assert!(pending.callback("https://127.0.0.1:49152/callback?code=xyz&state=s%2B1").is_err());
        assert!(pending.callback("http://user@127.0.0.1:49152/callback?code=xyz&state=s%2B1").is_err());
        assert!(pending.callback("http://127.0.0.1:49152/callback?state=s%2B1").unwrap_err().contains("no sign-in code"));
    }

    #[test]
    fn a_listener_off_this_machine_is_never_requested() {
        let page = PAGE.replace("127.0.0.1", "10.0.0.5");
        let pending = Pending::of(&page).unwrap();
        let err = pending.callback("http://10.0.0.5:49152/callback?code=x&state=s%2B1").unwrap_err();
        assert!(err.contains("10.0.0.5"), "{err}");
    }

    #[test]
    fn addresses_parse() {
        assert_eq!(parse_http("http://localhost/cb").unwrap().port, 80);
        assert_eq!(parse_http("http://[::1]:8080/cb?x=1").unwrap(), Address { host: "[::1]".into(), port: 8080, target: "/cb?x=1".into() });
        assert_eq!(parse_http("http://LOCALHOST:9?a").unwrap().target, "/?a");
        assert!(parse_http("ftp://x").is_none());
        assert!(parse_http("http://:80/").is_none());
        assert_eq!(decode("a%20b+c%zz"), "a b c%zz");
    }

    #[test]
    fn startup_failures_that_need_a_login_ask_for_one() {
        assert_eq!(startup_update("failed", None, Some("reauthenticationRequired")), Some(McpUpdate::Needed));
        assert_eq!(startup_update("failed", Some("run `codex mcp login linear`"), None), Some(McpUpdate::Needed));
        assert_eq!(startup_update("failed", Some("connection refused"), None), None);
        assert_eq!(startup_update("ready", None, None), Some(McpUpdate::Connected));
        assert_eq!(startup_update("starting", None, None), None);
    }

    #[tokio::test]
    async fn the_callback_reaches_the_listener() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 1024];
            let n = socket.read(&mut buf).await.unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await.unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        let address = Address { host: "127.0.0.1".into(), port, target: "/callback?code=1&state=s".into() };
        deliver(&address).await.unwrap();
        assert!(server.await.unwrap().starts_with("GET /callback?code=1&state=s HTTP/1.1\r\n"));
        // Nothing listening any more.
        assert!(deliver(&address).await.is_err());
    }
}
