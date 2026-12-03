//! Remote localhost tunnels, host side: ports listed, streams opened to a
//! loopback port, bytes both ways under the client's credit, and ends.

use std::io::{Read, Write};
use std::net::TcpListener;

use super::*;

fn tunnel(h: &Harness, command: TunnelCommand) -> Result<Reply, String> {
    h.engine.call(Command::Tunnel(command)).recv().unwrap()
}

fn open(h: &Harness, port: u16) -> StreamId {
    match tunnel(h, TunnelCommand::Open { port }) {
        Ok(Reply::Tunnel(TunnelReply::Opened { stream })) => stream,
        other => panic!("{other:?}"),
    }
}

/// The stream's data until `want` bytes arrived, and whether it closed.
fn read_stream(h: &mut Harness, stream: StreamId, want: usize, within: Duration) -> (Vec<u8>, Option<Option<String>>) {
    let deadline = Instant::now() + within;
    let mut seen = Vec::new();
    while Instant::now() < deadline && seen.len() < want {
        match h.events.try_recv() {
            Ok(Envelope { event: Event::TunnelData { stream: s, data }, .. }) if s == stream => seen.extend(data),
            Ok(Envelope { event: Event::TunnelClosed { stream: s, error }, .. }) if s == stream => return (seen, Some(error)),
            Ok(env) => h.apply(env.event),
            Err(_) => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    (seen, None)
}

fn closed(h: &mut Harness, stream: StreamId, within: Duration) -> bool {
    read_stream(h, stream, usize::MAX, within).1.is_some()
}

#[test]
fn lists_the_listening_ports() {
    let h = Harness::new();
    match tunnel(&h, TunnelCommand::Ports) {
        Ok(Reply::Tunnel(TunnelReply::Ports(ports))) => {
            assert!(ports.windows(2).all(|w| w[0].port < w[1].port), "sorted and unique: {ports:?}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_stream_carries_bytes_both_ways_once_credited() {
    let mut h = Harness::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.write_all(b"hello from the port").unwrap();
        let mut buf = [0u8; 5];
        socket.read_exact(&mut buf).unwrap();
        socket.write_all(&buf).unwrap();
        // Closing ends the stream.
    });
    let stream = open(&h, port);
    // Nothing is read before the client grants credit.
    let (early, _) = read_stream(&mut h, stream, 1, Duration::from_millis(200));
    assert!(early.is_empty(), "data arrived before any credit: {early:?}");
    // Credit for 5 bytes: exactly 5 arrive.
    tunnel(&h, TunnelCommand::Ack { stream, bytes: 5 }).unwrap();
    let (first, _) = read_stream(&mut h, stream, 5, Duration::from_secs(5));
    assert_eq!(first, b"hello");
    let (more, _) = read_stream(&mut h, stream, 1, Duration::from_millis(200));
    assert!(more.is_empty(), "read past the credit: {more:?}");
    tunnel(&h, TunnelCommand::Ack { stream, bytes: TUNNEL_WINDOW }).unwrap();
    let (rest, _) = read_stream(&mut h, stream, 14, Duration::from_secs(5));
    assert_eq!(rest, b" from the port");
    assert_eq!(tunnel(&h, TunnelCommand::Data { stream, data: b"echo!".to_vec() }), Ok(Reply::Done));
    let (echo, end) = read_stream(&mut h, stream, 5, Duration::from_secs(5));
    assert_eq!(echo, b"echo!");
    let end = end.or_else(|| read_stream(&mut h, stream, usize::MAX, Duration::from_secs(5)).1);
    assert_eq!(end, Some(None), "the port closing ends the stream cleanly");
    server.join().unwrap();
    assert!(tunnel(&h, TunnelCommand::Data { stream, data: b"late".to_vec() }).is_err(), "a closed stream takes no data");
}

#[test]
fn closing_a_stream_closes_the_connection_on_the_port() {
    let mut h = Harness::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stream = open(&h, port);
    let (mut socket, _) = listener.accept().unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert_eq!(tunnel(&h, TunnelCommand::Close { stream }), Ok(Reply::Done));
    let mut buf = [0u8; 1];
    assert_eq!(socket.read(&mut buf).unwrap_or(0), 0, "the port's connection is closed");
    assert!(!closed(&mut h, stream, Duration::from_millis(200)), "a stream the client closed sends no close back");
    assert_eq!(tunnel(&h, TunnelCommand::Close { stream }), Ok(Reply::Done), "closing twice is fine");
}

#[test]
fn opening_a_port_nothing_listens_on_fails() {
    let h = Harness::new();
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let error = tunnel(&h, TunnelCommand::Open { port }).unwrap_err();
    assert!(error.contains(&port.to_string()), "{error}");
    assert!(tunnel(&h, TunnelCommand::Open { port: 0 }).is_err());
}

#[test]
fn a_large_transfer_arrives_whole_in_order() {
    let mut h = Harness::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let body: Vec<u8> = (0..3 * TUNNEL_WINDOW as usize).map(|i| (i % 251) as u8).collect();
    let sent = body.clone();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.write_all(&sent).unwrap();
    });
    let stream = open(&h, port);
    tunnel(&h, TunnelCommand::Ack { stream, bytes: TUNNEL_WINDOW }).unwrap();
    let mut got = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while got.len() < body.len() {
        assert!(Instant::now() < deadline, "only {} of {} bytes arrived", got.len(), body.len());
        let (chunk, _) = read_stream(&mut h, stream, 1, Duration::from_millis(50));
        if !chunk.is_empty() {
            // Acknowledge what was consumed, as a client does.
            tunnel(&h, TunnelCommand::Ack { stream, bytes: chunk.len() as u32 }).unwrap();
            got.extend(chunk);
        }
    }
    assert!(got == body, "the bytes arrived changed or out of order");
    server.join().unwrap();
}
