//! The Preview pages headless against a real host in process: a dev
//! server on the computer's localhost is listed under More, Preview;
//! opening it serves it on the phone's loopback through the tunnel, where
//! the page comes from the computer; Reload reaches the web view, and an
//! address that isn't the computer's localhost says why.

use std::io::{BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use orbit_core::{EngineHandle, EngineOptions};
use orbit_net::host::HostControl;
use orbit_net::share::Share;
use orbit_proto::ShareCommand;

const WAIT: Duration = Duration::from_secs(20);
const CHILD: &str = "ORBIT_APP_PREVIEW_DEV_SERVER";

/// A dev server in a process of its own (the host leaves its own
/// process's ports out of the list), answering with the path asked for.
struct DevServer {
    port: u16,
    child: std::process::Child,
}

impl Drop for DevServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn dev_server() -> DevServer {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["serve_as_dev_server", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let port = loop {
        let line = lines.next().expect("the dev server said nothing").unwrap();
        if let Some((_, port)) = line.split_once("dev server on ") {
            break port.trim().parse().unwrap();
        }
    };
    std::thread::spawn(move || lines.for_each(drop));
    DevServer { port, child }
}

#[test]
#[ignore = "the dev server's own process"]
fn serve_as_dev_server() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    println!("dev server on {}", listener.local_addr().unwrap().port());
    for socket in listener.incoming() {
        let Ok(mut socket) = socket else { continue };
        std::thread::spawn(move || {
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match socket.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let line = String::from_utf8_lossy(&request);
            let path = line.split_whitespace().nth(1).unwrap_or("?").to_owned();
            let body = format!("served {path}");
            let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        });
    }
}

fn wait(app: &mut Headless, text: &str) {
    app.wait_for_within(text, WAIT).unwrap_or_else(|e| panic!("{e}"));
}

/// GETs `path` from the phone's loopback `port` until the page comes.
fn get(port: u16, path: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let attempt = (|| -> std::io::Result<String> {
            let mut socket = TcpStream::connect(("127.0.0.1", port))?;
            socket.set_read_timeout(Some(WAIT))?;
            write!(socket, "GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n")?;
            let mut response = String::new();
            socket.read_to_string(&mut response)?;
            Ok(response)
        })();
        match attempt {
            Ok(response) if response.starts_with("HTTP/1.1 200") => return response,
            other => assert!(Instant::now() < deadline, "the page never came: {other:?}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_phone_previews_the_computers_localhost_through_the_tunnel() {
    let dev = dev_server();

    // The host, sharing itself on an ephemeral port.
    let dir = tempfile::tempdir().unwrap();
    let engine = EngineHandle::start(EngineOptions { data_dir: dir.path().to_owned(), probe_providers: false }).unwrap();
    let share = Share::start(engine, Arc::new(HostControl::default()), dir.path());
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let status = share.command(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") }).unwrap();
    let code = share.command(ShareCommand::NewCode).unwrap().code.unwrap().code;
    let link = orbit_net::share::pair_link(&format!("ws://127.0.0.1:{port}/"), &code, &status.key);

    // The phone pairs.
    let data = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::new(Root::of::<orbit_mobile_app::App>());
    config.data_dir = Some(data.path().to_owned());
    config.environment.os = nsh_core::platform::Os::Linux;
    let mut app = Headless::start(config).unwrap();
    wait(&mut app, "Pair with a computer");
    app.type_text("id:pair-address", &link).unwrap();
    app.press("Pair").unwrap();
    let deadline = Instant::now() + WAIT;
    let request = loop {
        if let Some(request) = share.status().pending.first().cloned() {
            break request;
        }
        assert!(Instant::now() < deadline, "no pairing request");
        std::thread::sleep(Duration::from_millis(20));
    };
    share.command(ShareCommand::Confirm { request: request.id, accept: true }).unwrap();
    wait(&mut app, "Inbox");

    // More, Preview: the dev server is listed.
    app.press("More").unwrap();
    app.press("Preview").unwrap();
    let title = format!("localhost:{}", dev.port);
    wait(&mut app, &format!("text:{title}"));

    // An address elsewhere says why it doesn't open here.
    app.type_text("id:preview-address", "example.com").unwrap();
    app.press("label:Open address").unwrap();
    wait(&mut app, "text:Only the computer’s own localhost opens here: a port, or an address like localhost:3000.");

    // Opened: the bar shows the computer's address and where the phone
    // serves it; the page comes from the computer through that port.
    app.press(&format!("label:{title}")).unwrap();
    wait(&mut app, "label:Reload page");
    let texts = app.screen().texts().iter().map(|t| t.to_string()).collect::<Vec<_>>();
    let bar = texts.iter().find(|t| t.contains("through the tunnel")).unwrap();
    assert!(bar.starts_with(&format!("http://localhost:{}/", dev.port)), "{bar}");
    let local: u16 = bar.rsplit("localhost:").next().unwrap().split_whitespace().next().unwrap().parse().unwrap();
    assert!(get(local, "/from-the-phone").ends_with("served /from-the-phone"));

    // Reload reaches the web view.
    app.clear_commands();
    app.press("label:Reload page").unwrap();
    assert!(app.screen().sent(&nsh_core::Command::Reload), "{:?}", app.screen().commands());

    // Another path of the same port, typed in the bar, stays on that
    // phone port.
    app.type_text("id:preview-bar", &format!("localhost:{}/docs", dev.port)).unwrap();
    app.submit("id:preview-bar").unwrap();
    wait(&mut app, &format!("text:http://localhost:{}/docs · through the tunnel, at localhost:{local} on this phone", dev.port));
}
