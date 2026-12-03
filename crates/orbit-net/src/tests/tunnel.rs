//! Forwarded ports over a real server and client: a dev server on the
//! host's loopback reached from this side, and streams closed with the
//! connection.

use std::io::{BufRead, Read, Write};

use super::*;
use crate::{ForwardInfo, Forwards};

/// A connected client, its feed drained in the background.
fn connected(url: String) -> RemoteClient {
    let client = RemoteClient::connect(url, "secret".into()).unwrap();
    let mut feed = Backend::Remote(client.clone()).feed();
    collect(&mut feed, |u| u.iter().any(|u| matches!(u, Update::Status(ConnectionStatus::Connected))));
    std::thread::spawn(move || block_on(async move { while feed.next_batch().await.is_some() {} }));
    client
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_forwarded_port_carries_whole_responses_from_the_hosts_localhost() {
    let dir = tempfile::tempdir().unwrap();
    let client = connected(server(engine(dir.path()), "secret"));
    // A dev server on the host's loopback: a line in, a large body out.
    let dev = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let remote = dev.local_addr().unwrap().port();
    let body: Vec<u8> = (0..(5 * TUNNEL_WINDOW as usize / 2)).map(|i| (i % 253) as u8).collect();
    let served = body.clone();
    std::thread::spawn(move || {
        for socket in dev.incoming().take(2) {
            let mut socket = socket.unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&socket).read_line(&mut line).unwrap();
            assert_eq!(line, "GET /\n");
            socket.write_all(&served).unwrap();
        }
    });
    let forwards = Forwards::new(client.clone());
    // The host is this computer here, so its port number is taken: another
    // is chosen.
    let local = forwards.start(remote, None).unwrap();
    assert_ne!(local, remote);
    assert_eq!(forwards.start(remote, None), Ok(local), "starting twice keeps the forward");
    assert_eq!(forwards.local_port(remote), Some(local));
    for _ in 0..2 {
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", local)).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        socket.write_all(b"GET /\n").unwrap();
        let mut got = Vec::new();
        socket.read_to_end(&mut got).unwrap();
        assert_eq!(got.len(), body.len());
        assert!(got == body, "the body changed on the way");
    }
    wait_until("the connections to be counted down", || forwards.list()[0].connections == 0);
    assert_eq!(forwards.list(), vec![ForwardInfo { remote, local, connections: 0 }]);
    assert!(forwards.stop(remote));
    assert!(forwards.list().is_empty());
    wait_until("the stopped forward to stop accepting", || std::net::TcpStream::connect(("127.0.0.1", local)).is_err());
}

#[test]
fn preview_addresses_on_the_host_open_through_their_forward() {
    // No host is needed to start forwards: they bind here.
    let client = RemoteClient::connect("ws://127.0.0.1:9/".into(), "secret".into()).unwrap();
    let forwards = Forwards::new(client);
    // A port number free here keeps its address.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert_eq!(forwards.route_url(&format!("http://localhost:{free}/app?x=1")), Some(format!("http://localhost:{free}/app?x=1")));
    assert_eq!(forwards.local_port(free), Some(free));
    // One taken here gets another, and that address is left alone.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = taken.local_addr().unwrap().port();
    let routed = forwards.route_url(&format!("http://127.0.0.1:{busy}/")).unwrap();
    let local = forwards.local_port(busy).unwrap();
    assert_ne!(local, busy);
    assert_eq!(routed, format!("http://127.0.0.1:{local}/"));
    assert_eq!(forwards.route_url(&routed), None, "a forwarded address is not forwarded again");
    assert_eq!(forwards.route_url("https://example.com/"), None);
    assert_eq!(forwards.list().len(), 2);
}

#[test]
fn a_port_nothing_listens_on_closes_the_local_connection() {
    let dir = tempfile::tempdir().unwrap();
    let client = connected(server(engine(dir.path()), "secret"));
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let forwards = Forwards::new(client);
    let local = forwards.start(closed, None).unwrap();
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", local)).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut buf = [0u8; 1];
    assert!(matches!(socket.read(&mut buf), Ok(0)));
    // A chosen local port that is taken is refused.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let error = forwards.start(9, Some(taken.local_addr().unwrap().port())).unwrap_err();
    assert!(error.contains("taken"), "{error}");
}

#[test]
fn a_clients_streams_close_on_the_host_when_it_disconnects() {
    let dir = tempfile::tempdir().unwrap();
    let client = connected(server(engine(dir.path()), "secret"));
    let dev = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let remote = dev.local_addr().unwrap().port();
    let forwards = Forwards::new(client.clone());
    let local = forwards.start(remote, None).unwrap();
    let _held = std::net::TcpStream::connect(("127.0.0.1", local)).unwrap();
    let (mut on_host, _) = dev.accept().unwrap();
    on_host.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    // The client goes away without closing its stream.
    client.close();
    let mut buf = [0u8; 1];
    assert!(matches!(on_host.read(&mut buf), Ok(0)), "the host closed the stream with the connection");
}

#[test]
fn a_forward_moves_to_a_new_connection_on_the_same_port() {
    let dir = tempfile::tempdir().unwrap();
    let url = server(engine(dir.path()), "secret");
    let first = connected(url.clone());
    let dev = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let remote = dev.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for socket in dev.incoming() {
            let mut socket = socket.unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&socket).read_line(&mut line).unwrap();
            socket.write_all(b"pong").unwrap();
        }
    });
    let ask = |local: u16| {
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", local)).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        socket.write_all(b"ping\n").unwrap();
        let mut got = Vec::new();
        let _ = socket.read_to_end(&mut got);
        got
    };
    let forwards = Forwards::new(first.clone());
    let local = forwards.start(remote, None).unwrap();
    assert_eq!(ask(local), b"pong");
    // The old connection closes; the forward follows the new one, on the
    // same local port.
    first.close();
    forwards.set_client(connected(url));
    assert_eq!(forwards.local_port(remote), Some(local));
    assert_eq!(ask(local), b"pong");
}
