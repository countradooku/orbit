//! The phone's preview browser against a real host in process: a dev
//! server on the host's loopback is listed, opened on the phone's own
//! loopback through the tunnel, keeps its phone port across a trip to the
//! background, and stops with the host.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use orbit_core::{EngineHandle, EngineOptions};
use orbit_mobile::*;

const WAIT: Duration = Duration::from_secs(15);

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

fn host(engine: EngineHandle, token: &str) -> String {
    let token = token.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            orbit_net::server::serve_on(engine, listener, token).await.unwrap();
        })
    });
    format!("ws://{}/", rx.recv().unwrap())
}

/// A dev server on the host's loopback answering every request with the
/// path it asked for, in a process of its own (the host leaves its own
/// process's ports out of the list). Killed when dropped.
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

const CHILD: &str = "ORBIT_PREVIEW_DEV_SERVER";

fn dev_server() -> DevServer {
    use std::io::BufRead as _;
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
    // Keep reading its output so it never blocks on a full pipe.
    std::thread::spawn(move || lines.for_each(drop));
    DevServer { port, child }
}

/// The dev server's process: runs only when `dev_server` starts it.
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

/// GETs `path` from the phone's loopback `port`, as the web view would.
fn get(port: u16, path: &str) -> std::io::Result<String> {
    let mut socket = TcpStream::connect(("127.0.0.1", port))?;
    socket.set_read_timeout(Some(WAIT))?;
    write!(socket, "GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n")?;
    let mut response = String::new();
    socket.read_to_string(&mut response)?;
    Ok(response)
}

fn connect(core: &OrbitCore, id: &str) {
    core.connect(id.to_owned()).unwrap();
    wait_connected(core);
}

fn wait_connected(core: &OrbitCore) {
    let deadline = Instant::now() + WAIT;
    while core.connection().phase != ConnectionPhase::Connected {
        assert!(Instant::now() < deadline, "never connected");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// GETs until the page comes (the connection may still be settling).
fn get_eventually(port: u16, path: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        match get(port, path) {
            Ok(response) if response.starts_with("HTTP/1.1 200") => return response,
            other => assert!(Instant::now() < deadline, "the page never came: {other:?}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_phone_lists_the_hosts_ports_and_opens_one_through_the_tunnel() {
    let server = dev_server();
    let dev = server.port;
    let host_dir = tempfile::tempdir().unwrap();
    let phone_dir = tempfile::tempdir().unwrap();
    let engine = EngineHandle::start(EngineOptions { data_dir: host_dir.path().to_owned(), probe_providers: false }).unwrap();
    let address = host(engine, "secret");
    let core = Arc::new(OrbitCore::new(phone_dir.path().to_string_lossy().into_owned(), new_cache_key()).unwrap());
    let paired = core.add_host(address, "secret".into(), "Desk".into()).unwrap();
    connect(&core, &paired.id);

    // Not connected through anything yet: nothing is served on the phone.
    assert!(core.preview_forwards().is_empty());

    // The dev server is among the host's listening ports (where the host
    // can list them: lsof, /proc or netstat).
    let ports = block_on(core.preview_ports()).unwrap();
    if !cfg!(windows) {
        let row = ports.iter().find(|p| p.port == dev).unwrap_or_else(|| panic!("{dev} not in {ports:?}"));
        assert_eq!((row.title.clone(), row.forwarded), (format!("localhost:{dev}"), None));
    }

    // Opened: served on the phone's loopback (another number, the host's
    // own is taken here, on the same machine), the page comes through.
    let page = core.preview_open(&format!("localhost:{dev}/app?x=1")).unwrap();
    assert_eq!(page.remote, dev);
    assert_ne!(page.local, dev, "the same machine: the host's port is taken");
    assert_eq!(page.url, format!("http://localhost:{}/app?x=1", page.local));
    assert_eq!(page.address, format!("http://localhost:{dev}/app?x=1"));
    assert!(get_eventually(page.local, "/app?x=1").ends_with("served /app?x=1"));
    // The address bar shows the host's address for any page of the forward.
    assert_eq!(core.preview_address_of(&format!("http://localhost:{}/other", page.local)), Some(format!("http://localhost:{dev}/other")));
    assert_eq!(core.preview_address_of("https://example.com/"), None);

    // Opening it again reuses the forward; the list says it is served.
    assert_eq!(core.preview_open(&dev.to_string()).unwrap().local, page.local);
    let ports = block_on(core.preview_ports()).unwrap();
    if !cfg!(windows) {
        assert_eq!(ports.iter().find(|p| p.port == dev).unwrap().forwarded, Some(page.local));
    }

    // Other sites aren't the tunnel's.
    assert_eq!(core.preview_open("example.com").unwrap_err().kind, MobileErrorKind::Invalid);

    // Back from the background: the same phone port, on the new connection.
    core.suspend();
    core.resume();
    wait_connected(&core);
    assert_eq!(core.preview_forwards().iter().map(|f| (f.remote, f.local)).collect::<Vec<_>>(), [(dev, page.local)]);
    assert!(get_eventually(page.local, "/again").ends_with("served /again"));

    // Stopped: nothing listens on the phone port any more.
    assert!(core.preview_stop(dev));
    assert!(!core.preview_stop(dev));
    assert!(get(page.local, "/").is_err(), "the forward still answers");

    // Forgetting the host stops every forward.
    let page = core.preview_open(&dev.to_string()).unwrap();
    assert!(get_eventually(page.local, "/").ends_with("served /"));
    core.disconnect();
    assert!(core.preview_forwards().is_empty());
    assert!(get(page.local, "/").is_err(), "the forward outlived its host");
    assert_eq!(core.preview_open(&dev.to_string()).unwrap_err().kind, MobileErrorKind::Host);
}
