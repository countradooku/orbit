//! Cookies copied from an installed Chromium browser, the parts every
//! platform shares.
//!
//! Orbit never decrypts a browser's cookies itself. It copies the profile's
//! cookie database and its `Local State` (which holds the key's wrapping) to
//! a private temporary folder and lets the same browser, started headless on
//! that copy, decrypt them as it always does (the system keychain, keyring
//! or DPAPI; on Windows Chrome's app-bound key is unwrapped for Chrome's own
//! program only, which is why the browser itself reads them). Its cookies
//! are then read over the DevTools Protocol.
//!
//! On macOS and Linux the browser is driven over a pipe (see the Chrome
//! engine's `cookies` module). Windows has no such pipe for a child
//! process, so there the browser gets a debugging port on the loopback
//! interface, chosen by the browser, for the moment it takes to read the
//! cookies: [`read_over_port`]. The copy is deleted afterwards; nothing
//! leaves the computer.

use std::io::{BufRead as _, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};

/// Copies the cookie files of `profile` (a folder such as `Default` inside
/// the browser's user data folder `user_data`) into `to`.
pub(crate) fn copy_profile(user_data: &Path, profile: &str, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to.join(profile).join("Network"))?;
    let local_state = user_data.join("Local State");
    if local_state.exists() {
        std::fs::copy(&local_state, to.join("Local State"))?;
    }
    let mut copied = false;
    for relative in ["Network/Cookies", "Network/Cookies-journal", "Cookies", "Cookies-journal"] {
        let from = user_data.join(profile).join(relative);
        if from.exists() {
            std::fs::copy(&from, to.join(profile).join(relative)).with_context(|| {
                // Windows keeps a running browser's cookie database locked.
                format!("copying {} (close the browser and try again)", from.display())
            })?;
            copied |= !relative.ends_with("journal");
        }
    }
    anyhow::ensure!(copied, "no cookies in {}", user_data.join(profile).display());
    Ok(())
}

/// The parameters `Storage.setCookies` (or a page's `Network.setCookies`)
/// takes for a cookie `Storage.getCookies` gave; `None` for one that
/// couldn't be decrypted (no value).
pub(crate) fn cookie_param(cookie: &Value) -> Option<Value> {
    let mut param = serde_json::Map::new();
    for key in ["name", "value", "domain", "path", "secure", "httpOnly", "sameSite", "priority", "sourceScheme", "sourcePort"] {
        if let Some(value) = cookie.get(key).filter(|v| !v.is_null()) {
            param.insert(key.to_owned(), value.clone());
        }
    }
    // Session cookies have no expiry (-1).
    if let Some(expires) = cookie["expires"].as_f64().filter(|e| *e > 0.) {
        param.insert("expires".into(), json!(expires));
    }
    let named = param.get("name").and_then(Value::as_str).is_some_and(|n| !n.is_empty());
    let has_value = param.get("value").and_then(Value::as_str).is_some_and(|v| !v.is_empty());
    (named && has_value).then_some(Value::Object(param))
}

/// A private scratch folder for a profile copy, removed when dropped.
pub(crate) struct Scratch(pub PathBuf);

impl Scratch {
    pub(crate) fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("orbit-cookie-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
        }
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Reads the cookies of `profile` in the browser whose user data folder is
/// `user_data`, run by `program`, through a debugging port on a copy of the
/// profile. `extra` is added to the browser's command line. Blocks: call it
/// off the UI thread. Returns them as `Storage.setCookies` takes them.
#[cfg_attr(unix, allow(dead_code))]
pub(crate) fn read_over_port(program: &Path, user_data: &Path, profile: &str, extra: &[&str]) -> Result<Vec<Value>> {
    let scratch = Scratch::new()?;
    copy_profile(user_data, profile, &scratch.0)?;
    let mut browser = PortBrowser::launch(program, &scratch.0, extra)?;
    let reply = browser.call("Storage.getCookies", json!({}));
    browser.kill();
    let reply = reply.context("reading the cookies")?;
    Ok(reply["cookies"].as_array().into_iter().flatten().filter_map(cookie_param).collect())
}

/// A headless browser on a debugging port of the loopback interface, which
/// it picks itself (`--remote-debugging-port=0`), killed when dropped.
pub(crate) struct PortBrowser {
    child: Option<Child>,
    socket: WebSocket,
    next_id: u64,
}

impl PortBrowser {
    /// Starts `program` headless on `user_data` and connects to it.
    pub(crate) fn launch(program: &Path, user_data: &Path, extra: &[&str]) -> Result<Self> {
        let active_port = user_data.join("DevToolsActivePort");
        let _ = std::fs::remove_file(&active_port);
        let mut command = Command::new(program);
        command
            .arg("--headless=new")
            .arg("--remote-debugging-port=0")
            .arg("--remote-debugging-address=127.0.0.1")
            .arg(format!("--user-data-dir={}", user_data.display()))
            .args(["--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-sync"])
            .args(["--disable-background-networking", "--disable-component-update", "about:blank"])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command.spawn().with_context(|| format!("starting {}", program.display()))?;
        let mut browser = Self { child: Some(child), socket: WebSocket::closed(), next_id: 0 };
        // The browser writes its port and the browser target's path once it listens.
        let deadline = Instant::now() + Duration::from_secs(30);
        let (port, path) = loop {
            if let Some(found) = std::fs::read_to_string(&active_port).ok().and_then(|text| parse_active_port(&text)) {
                break found;
            }
            if let Some(child) = browser.child.as_mut()
                && let Ok(Some(status)) = child.try_wait()
            {
                bail!("{} exited ({status}) before it could be read", program.display());
            }
            if Instant::now() > deadline {
                bail!("{} didn't open its debugging port", program.display());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        browser.socket = WebSocket::connect(port, &path)?;
        Ok(browser)
    }

    /// Sends a browser-level command and waits for its reply.
    pub(crate) fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.socket.send_text(&json!({ "id": id, "method": method, "params": params }).to_string())?;
        loop {
            let message: Value = serde_json::from_str(&self.socket.read_text()?)?;
            if message["id"].as_u64() != Some(id) {
                continue; // an event
            }
            if let Some(error) = message.get("error") {
                bail!("{method}: {}", error["message"].as_str().unwrap_or("failed"));
            }
            return Ok(message["result"].clone());
        }
    }

    /// Asks the browser to quit (it writes its cookies out) and waits a
    /// few seconds for it, then kills it.
    #[cfg(test)]
    fn close(&mut self) {
        let _ = self.socket.send_text(r#"{"id":0,"method":"Browser.close"}"#);
        if let Some(child) = self.child.as_mut() {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.kill();
    }

    pub(crate) fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for PortBrowser {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The port and browser target path in a `DevToolsActivePort` file: the
/// port on the first line, the path on the second.
pub(crate) fn parse_active_port(text: &str) -> Option<(u16, String)> {
    let mut lines = text.lines();
    let port = lines.next()?.trim().parse().ok().filter(|p| *p != 0)?;
    let path = lines.next()?.trim();
    path.starts_with("/devtools/browser/").then(|| (port, path.to_owned()))
}

/// Just enough of a WebSocket client (RFC 6455) for the DevTools Protocol
/// on the loopback interface: text messages, masked as a client must, and
/// fragmented or large replies.
pub(crate) struct WebSocket {
    stream: Option<TcpStream>,
}

impl WebSocket {
    fn closed() -> Self {
        Self { stream: None }
    }

    pub(crate) fn connect(port: u16, path: &str) -> Result<Self> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).context("connecting to the browser")?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        let key = {
            use base64::Engine as _;
            let nonce: [u8; 16] = std::array::from_fn(|i| (std::process::id() as u8).wrapping_mul(31).wrapping_add(i as u8 * 7));
            base64::engine::general_purpose::STANDARD.encode(nonce)
        };
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut status = String::new();
        reader.read_line(&mut status)?;
        if !status.split_whitespace().nth(1).is_some_and(|code| code == "101") {
            bail!("the browser refused the connection: {}", status.trim());
        }
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                break;
            }
        }
        // Nothing follows the handshake until a command is sent, so the
        // reader holds no frame bytes.
        Ok(Self { stream: Some(stream) })
    }

    fn stream(&mut self) -> Result<&mut TcpStream> {
        self.stream.as_mut().ok_or_else(|| anyhow!("not connected"))
    }

    pub(crate) fn send_text(&mut self, text: &str) -> Result<()> {
        let frame = encode_frame(0x1, text.as_bytes(), mask_key());
        self.stream()?.write_all(&frame)?;
        Ok(())
    }

    /// The next text message, answering pings on the way.
    pub(crate) fn read_text(&mut self) -> Result<String> {
        let mut message = Vec::new();
        loop {
            let (fin, opcode, payload) = read_frame(self.stream()?)?;
            match opcode {
                0x0 | 0x1 => {
                    message.extend_from_slice(&payload);
                    if fin {
                        return String::from_utf8(message).context("a message that isn't UTF-8");
                    }
                }
                0x8 => bail!("the browser closed the connection"),
                0x9 => {
                    let pong = encode_frame(0xA, &payload, mask_key());
                    self.stream()?.write_all(&pong)?;
                }
                _ => {}
            }
        }
    }
}

fn mask_key() -> [u8; 4] {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(7);
    nanos.to_le_bytes()
}

/// A final client frame: masked, with the length in 7, 16 or 64 bits.
pub(crate) fn encode_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = vec![0x80 | opcode];
    let len = payload.len();
    if len < 126 {
        frame.push(0x80 | len as u8);
    } else if len <= usize::from(u16::MAX) {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    frame
}

/// Reads one frame: whether it is the last of its message, its opcode and
/// its (unmasked) payload.
pub(crate) fn read_frame(reader: &mut impl Read) -> Result<(bool, u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    reader.read_exact(&mut head)?;
    let (fin, opcode, masked) = (head[0] & 0x80 != 0, head[0] & 0x0F, head[1] & 0x80 != 0);
    let len = match head[1] & 0x7F {
        126 => {
            let mut bytes = [0u8; 2];
            reader.read_exact(&mut bytes)?;
            u64::from(u16::from_be_bytes(bytes))
        }
        127 => {
            let mut bytes = [0u8; 8];
            reader.read_exact(&mut bytes)?;
            u64::from_be_bytes(bytes)
        }
        len => u64::from(len),
    };
    anyhow::ensure!(len <= 256 << 20, "a message of {len} bytes");
    let mask = if masked {
        let mut mask = [0u8; 4];
        reader.read_exact(&mut mask)?;
        Some(mask)
    } else {
        None
    };
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload)?;
    if let Some(mask) = mask {
        payload.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
    }
    Ok((fin, opcode, payload))
}

/// The Chromium browsers a Windows user can have, as (name, user data
/// folder, programs that may run it), from `%LOCALAPPDATA%`,
/// `%ProgramFiles%` and `%ProgramFiles(x86)%`.
pub(crate) fn windows_candidates(
    local_app_data: &Path,
    program_files: &[PathBuf],
) -> Vec<(&'static str, PathBuf, Vec<PathBuf>)> {
    let installed = |relative: &str| -> Vec<PathBuf> {
        std::iter::once(local_app_data.to_owned()).chain(program_files.iter().cloned()).map(|base| base.join(relative)).collect()
    };
    vec![
        (
            "Google Chrome",
            local_app_data.join(r"Google\Chrome\User Data"),
            installed(r"Google\Chrome\Application\chrome.exe"),
        ),
        ("Chromium", local_app_data.join(r"Chromium\User Data"), installed(r"Chromium\Application\chrome.exe")),
        (
            "Brave",
            local_app_data.join(r"BraveSoftware\Brave-Browser\User Data"),
            installed(r"BraveSoftware\Brave-Browser\Application\brave.exe"),
        ),
        (
            "Microsoft Edge",
            local_app_data.join(r"Microsoft\Edge\User Data"),
            installed(r"Microsoft\Edge\Application\msedge.exe"),
        ),
    ]
}

/// The installed Chromium browsers of this Windows user with a profile:
/// name, user data folder and program.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn windows_sources() -> Vec<(&'static str, PathBuf, PathBuf)> {
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else { return Vec::new() };
    let program_files: Vec<PathBuf> =
        ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os).map(PathBuf::from).collect();
    windows_candidates(&local, &program_files)
        .into_iter()
        .filter(|(_, data, _)| data.join("Default").is_dir())
        .filter_map(|(name, data, programs)| Some((name, data, programs.into_iter().find(|p| p.is_file())?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_carry_what_setting_them_takes() {
        let cookie = json!({
            "name": "sid", "value": "abc", "domain": ".example.com", "path": "/", "expires": 1.9e9,
            "size": 6, "httpOnly": true, "secure": true, "session": false, "sameSite": "Lax", "priority": "Medium",
            "sourceScheme": "Secure", "sourcePort": 443
        });
        let param = cookie_param(&cookie).unwrap();
        assert_eq!(param["name"], "sid");
        assert_eq!(param["expires"], 1.9e9);
        assert!(param.get("size").is_none() && param.get("session").is_none());
        // A session cookie keeps no expiry; one that couldn't be decrypted is left out.
        assert!(cookie_param(&json!({ "name": "a", "value": "1", "expires": -1 })).unwrap().get("expires").is_none());
        assert!(cookie_param(&json!({ "name": "a", "value": "" })).is_none());
    }

    #[test]
    fn a_profile_without_cookies_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("from/Default/Network")).unwrap();
        assert!(copy_profile(&dir.path().join("from"), "Default", &dir.path().join("to")).is_err());
        std::fs::write(dir.path().join("from/Default/Network/Cookies"), b"db").unwrap();
        std::fs::write(dir.path().join("from/Local State"), b"{}").unwrap();
        copy_profile(&dir.path().join("from"), "Default", &dir.path().join("to")).unwrap();
        assert!(dir.path().join("to/Default/Network/Cookies").exists() && dir.path().join("to/Local State").exists());
    }

    #[test]
    fn the_active_port_file_names_the_browser_target() {
        assert_eq!(
            parse_active_port("9222\n/devtools/browser/ab-cd\n"),
            Some((9222, "/devtools/browser/ab-cd".to_owned()))
        );
        assert_eq!(parse_active_port("0\n/devtools/browser/x"), None);
        assert_eq!(parse_active_port("9222\n"), None);
        assert_eq!(parse_active_port("9222\n/other"), None);
    }

    #[test]
    fn frames_round_trip_with_every_length_form() {
        for len in [0usize, 5, 125, 126, 65535, 65536, 200_000] {
            let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let frame = encode_frame(0x1, &payload, [1, 2, 3, 4]);
            let (fin, opcode, read) = read_frame(&mut frame.as_slice()).unwrap();
            assert!(fin);
            assert_eq!(opcode, 1);
            assert_eq!(read, payload, "length {len}");
        }
        // An unmasked server frame, not final.
        let server = [0x01, 0x03, b'a', b'b', b'c'];
        assert_eq!(read_frame(&mut server.as_slice()).unwrap(), (false, 1, b"abc".to_vec()));
    }

    #[test]
    fn windows_browsers_are_looked_for_per_user_and_per_machine() {
        let local = PathBuf::from(r"C:\Users\me\AppData\Local");
        let candidates = windows_candidates(&local, &[PathBuf::from(r"C:\Program Files")]);
        let (name, data, programs) = &candidates[3];
        assert_eq!(*name, "Microsoft Edge");
        assert_eq!(data, &local.join(r"Microsoft\Edge\User Data"));
        assert_eq!(programs.len(), 2);
        assert!(programs[1].ends_with(r"Microsoft\Edge\Application\msedge.exe"));
        assert!(candidates.iter().any(|(name, _, _)| *name == "Brave"));
    }

    /// A real Chrome on a port: a cookie set over the socket is read back.
    /// Skipped when no Chromium browser is installed.
    #[test]
    fn cookies_are_read_from_a_browser_on_a_port() {
        let program = if cfg!(target_os = "macos") {
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
        } else if cfg!(windows) {
            match windows_sources().first() {
                Some((_, _, program)) => program.clone(),
                None => return,
            }
        } else {
            PathBuf::from("/usr/bin/google-chrome")
        };
        if !program.is_file() {
            eprintln!("skipped: no Chrome at {}", program.display());
            return;
        }
        let profile = tempfile::tempdir().unwrap();
        let extra: &[&str] = if cfg!(target_os = "macos") { &["--use-mock-keychain"] } else { &["--password-store=basic"] };
        let mut browser = PortBrowser::launch(&program, profile.path(), extra).unwrap();
        let cookie = json!({ "name": "orbit", "value": "kept", "domain": "example.com", "path": "/", "expires": 2.0e9 });
        browser.call("Storage.setCookies", json!({ "cookies": [cookie] })).unwrap();
        let reply = browser.call("Storage.getCookies", json!({})).unwrap();
        let read: Vec<Value> = reply["cookies"].as_array().into_iter().flatten().filter_map(cookie_param).collect();
        assert!(read.iter().any(|c| c["name"] == "orbit" && c["value"] == "kept"), "{reply}");
        browser.close();

        // The whole import, as Windows runs it: a copy of that profile is
        // opened by the same browser, which decrypts its cookies.
        let read = read_over_port(&program, profile.path(), "Default", extra).unwrap();
        assert!(read.iter().any(|c| c["name"] == "orbit" && c["value"] == "kept"), "{read:?}");
    }
}
