//! The Chrome DevTools Protocol over `--remote-debugging-pipe`.
//!
//! Chrome reads commands from its file descriptor 3 and writes replies and
//! events to its descriptor 4, each message one JSON object followed by a
//! NUL byte. Nothing listens on a port, so no other local process can drive
//! the browser.
//!
//! * [`Connection::call`] sends a command and resolves with its reply, matched
//!   by the command's `id`.
//! * Events are routed by their `sessionId` (one per page, from
//!   `Target.attachToTarget` with `flatten`) to the handler registered for
//!   that session; browser-level events (no session) reach every handler
//!   registered with [`Connection::subscribe_browser`].
//! * Handlers run on the reading thread, so they must be quick: a page's
//!   handler acknowledges screencast frames there and hands everything else
//!   to the UI thread.
//!
//! When the pipe closes (Chrome exited or crashed), pending calls fail and
//! every handler gets [`Event::closed`].

use std::collections::HashMap;
use std::future::Future;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use futures::channel::oneshot;
use serde_json::{Value, json};

/// A protocol event: `Page.frameNavigated`, `Page.screencastFrame`…
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Event {
    pub method: String,
    pub params: Value,
}

/// The method of the event a handler gets once the browser has gone away.
pub(crate) const CLOSED: &str = "Orbit.closed";

impl Event {
    /// What handlers get when the pipe closes.
    pub(crate) fn closed() -> Self {
        Self { method: CLOSED.into(), params: Value::Null }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.method == CLOSED
    }

    /// A string parameter, or `""`.
    pub(crate) fn str(&self, key: &str) -> &str {
        self.params.get(key).and_then(Value::as_str).unwrap_or_default()
    }
}

type Handler = Arc<dyn Fn(Event) + Send + Sync>;
/// Where a reply goes: to the caller, or (`None`) to the log when it is an error.
type Reply = Option<oneshot::Sender<Result<Value>>>;

/// One side of the pipe: commands out, replies and events in.
#[derive(Clone)]
pub(crate) struct Connection {
    inner: Arc<Inner>,
}

struct Inner {
    writer: Mutex<Box<dyn Write + Send>>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, (String, Reply)>>,
    sessions: Mutex<HashMap<String, Handler>>,
    browser: Mutex<Vec<(u64, Handler)>>,
    next_subscription: AtomicU64,
    closed: AtomicBool,
}

/// Unsubscribes a browser-level handler when dropped.
pub(crate) struct BrowserSubscription {
    connection: Connection,
    id: u64,
}

impl Drop for BrowserSubscription {
    fn drop(&mut self) {
        self.connection.inner.browser.lock().unwrap_or_else(|e| e.into_inner()).retain(|(id, _)| *id != self.id);
    }
}

impl Connection {
    /// A connection that writes commands to `writer`. Feed what the browser
    /// writes back to [`Connection::read_from`] on a thread of its own.
    pub(crate) fn new(writer: impl Write + Send + 'static) -> Self {
        Self {
            inner: Arc::new(Inner {
                writer: Mutex::new(Box::new(writer)),
                next_id: AtomicU64::new(1),
                pending: Mutex::default(),
                sessions: Mutex::default(),
                browser: Mutex::default(),
                next_subscription: AtomicU64::new(1),
                closed: AtomicBool::new(false),
            }),
        }
    }

    /// Whether the browser has gone away.
    pub(crate) fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    /// Sends `method` to the browser (`session` `None`) or to a page, and
    /// resolves with the reply's `result`, or its `error` as an error.
    pub(crate) fn call(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value>> + Send + 'static + use<> {
        let (tx, rx) = oneshot::channel();
        let sent = self.register(session, method, params, Some(tx));
        async move {
            sent?;
            rx.await.map_err(|_| anyhow!("the browser has exited"))?
        }
    }

    /// Sends `method` without waiting for its reply; an error reply is logged.
    pub(crate) fn send(&self, session: Option<&str>, method: &str, params: Value) {
        if let Err(err) = self.register(session, method, params, None) {
            log::debug!("{err:#}");
        }
    }

    fn register(&self, session: Option<&str>, method: &str, params: Value, reply: Reply) -> Result<()> {
        if self.is_closed() {
            return Err(anyhow!("{method}: the browser has exited"));
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock_pending().insert(id, (method.to_owned(), reply));
        self.write(&command(id, session, method, params)).map_err(|err| {
            self.lock_pending().remove(&id);
            anyhow!("sending {method}: {err}")
        })
    }

    /// Sends `method` without waiting for or reading its reply: for the
    /// many small messages input and frame acknowledgements make.
    pub(crate) fn notify(&self, session: Option<&str>, method: &str, params: Value) {
        if self.is_closed() {
            return;
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        if let Err(err) = self.write(&command(id, session, method, params)) {
            log::debug!("{method}: {err}");
        }
    }

    /// Routes the events of `session` to `handler`.
    pub(crate) fn subscribe(&self, session: &str, handler: impl Fn(Event) + Send + Sync + 'static) {
        self.lock_sessions().insert(session.to_owned(), Arc::new(handler));
    }

    /// Stops routing the events of `session`.
    pub(crate) fn unsubscribe(&self, session: &str) {
        self.lock_sessions().remove(session);
    }

    /// Routes browser-level events (those without a session) to `handler`
    /// until the returned subscription is dropped.
    pub(crate) fn subscribe_browser(&self, handler: impl Fn(Event) + Send + Sync + 'static) -> BrowserSubscription {
        let id = self.inner.next_subscription.fetch_add(1, Ordering::Relaxed);
        self.inner.browser.lock().unwrap_or_else(|e| e.into_inner()).push((id, Arc::new(handler)));
        BrowserSubscription { connection: self.clone(), id }
    }

    /// Reads messages from `reader` until it ends, dispatching each; then
    /// closes the connection. Blocking: run it on its own thread.
    pub(crate) fn read_from(&self, reader: impl Read) {
        let mut frames = FrameReader::new(reader);
        loop {
            match frames.next_frame() {
                Ok(Some(frame)) => self.dispatch(&frame),
                Ok(None) => break,
                Err(err) => {
                    log::warn!("reading from the browser: {err}");
                    break;
                }
            }
        }
        self.close();
    }

    /// Handles one message from the browser: a reply or an event.
    pub(crate) fn dispatch(&self, frame: &[u8]) {
        let message: Value = match serde_json::from_slice(frame) {
            Ok(message) => message,
            Err(err) => {
                log::warn!("unreadable message from the browser: {err}");
                return;
            }
        };
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let Some((method, reply)) = self.lock_pending().remove(&id) else { return };
            let result = match message.get("error") {
                Some(error) => {
                    let text = error.get("message").and_then(Value::as_str).unwrap_or("unknown error");
                    Err(anyhow!("{method}: {text}"))
                }
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            match reply {
                Some(reply) => {
                    let _ = reply.send(result);
                }
                None => {
                    if let Err(err) = result {
                        log::debug!("{err:#}");
                    }
                }
            }
            return;
        }
        let Some(method) = message.get("method").and_then(Value::as_str) else { return };
        let event = Event { method: method.to_owned(), params: message.get("params").cloned().unwrap_or(Value::Null) };
        match message.get("sessionId").and_then(Value::as_str) {
            Some(session) => {
                let handler = self.lock_sessions().get(session).cloned();
                if let Some(handler) = handler {
                    handler(event);
                }
            }
            None => {
                let handlers: Vec<Handler> =
                    self.inner.browser.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, h)| h.clone()).collect();
                for handler in handlers {
                    handler(event.clone());
                }
            }
        }
    }

    /// The browser has gone away: fail what waits and tell every handler.
    pub(crate) fn close(&self) {
        if self.inner.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let pending: Vec<_> = self.lock_pending().drain().collect();
        for (_, (method, reply)) in pending {
            if let Some(reply) = reply {
                let _ = reply.send(Err(anyhow!("{method}: the browser has exited")));
            }
        }
        let sessions: Vec<Handler> = self.lock_sessions().drain().map(|(_, h)| h).collect();
        let browser: Vec<Handler> =
            self.inner.browser.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, h)| h.clone()).collect();
        for handler in sessions.into_iter().chain(browser) {
            handler(Event::closed());
        }
    }

    fn write(&self, message: &[u8]) -> io::Result<()> {
        let mut writer = self.inner.writer.lock().unwrap_or_else(|e| e.into_inner());
        writer.write_all(message)?;
        writer.flush()
    }

    fn lock_pending(&self) -> std::sync::MutexGuard<'_, HashMap<u64, (String, Reply)>> {
        self.inner.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Handler>> {
        self.inner.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One command, framed: JSON and a NUL.
fn command(id: u64, session: Option<&str>, method: &str, params: Value) -> Vec<u8> {
    let mut message = json!({ "id": id, "method": method, "params": params });
    if let Some(session) = session {
        message["sessionId"] = Value::String(session.to_owned());
    }
    let mut bytes = serde_json::to_vec(&message).unwrap_or_default();
    bytes.push(0);
    bytes
}

/// Splits what the browser writes into its NUL-terminated messages.
pub(crate) struct FrameReader<R> {
    reader: R,
    buffer: Vec<u8>,
    /// Where the next search for a NUL starts: everything before it was
    /// searched already.
    scanned: usize,
}

impl<R: Read> FrameReader<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self { reader, buffer: Vec::with_capacity(64 * 1024), scanned: 0 }
    }

    /// The next message without its NUL, or `None` at the end of the
    /// stream. A partial message at the end is dropped.
    pub(crate) fn next_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(offset) = memchr::memchr(0, &self.buffer[self.scanned..]) {
                let end = self.scanned + offset;
                let frame = self.buffer[..end].to_vec();
                self.buffer.drain(..=end);
                self.scanned = 0;
                return Ok(Some(frame));
            }
            self.scanned = self.buffer.len();
            let mut chunk = [0u8; 64 * 1024];
            let read = match self.reader.read(&mut chunk) {
                Ok(0) => return Ok(None),
                Ok(read) => read,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// A writer the test can read back.
    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Sink {
        fn messages(&self) -> Vec<Value> {
            let bytes = self.0.lock().unwrap().clone();
            assert_eq!(bytes.last(), Some(&0), "every command ends with a NUL");
            bytes.split(|b| *b == 0).filter(|m| !m.is_empty()).map(|m| serde_json::from_slice(m).unwrap()).collect()
        }
    }

    /// Reads in the chunks given, to split messages across reads.
    struct Chunks(Vec<Vec<u8>>);

    impl Read for Chunks {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let chunk = self.0.remove(0);
            buf[..chunk.len()].copy_from_slice(&chunk);
            Ok(chunk.len())
        }
    }

    #[test]
    fn frames_split_on_nul_across_reads() {
        let mut reader = FrameReader::new(Chunks(vec![
            b"{\"a\":1}\0{\"b\"".to_vec(),
            b":2}".to_vec(),
            b"\0\0{\"c\":3}\0{\"partial\"".to_vec(),
        ]));
        assert_eq!(reader.next_frame().unwrap().unwrap(), b"{\"a\":1}");
        assert_eq!(reader.next_frame().unwrap().unwrap(), b"{\"b\":2}");
        assert_eq!(reader.next_frame().unwrap().unwrap(), b"", "an empty message is still a message");
        assert_eq!(reader.next_frame().unwrap().unwrap(), b"{\"c\":3}");
        assert_eq!(reader.next_frame().unwrap(), None, "a partial message at the end is dropped");
    }

    #[test]
    fn commands_are_framed_with_their_session() {
        let sink = Sink::default();
        let connection = Connection::new(sink.clone());
        connection.notify(None, "Browser.getVersion", json!({}));
        connection.notify(Some("S1"), "Page.navigate", json!({ "url": "http://localhost:3000/" }));
        let messages = sink.messages();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["method"], "Browser.getVersion");
        assert!(messages[0].get("sessionId").is_none());
        assert_eq!(messages[1]["sessionId"], "S1");
        assert_eq!(messages[1]["params"]["url"], "http://localhost:3000/");
        assert_ne!(messages[0]["id"], messages[1]["id"], "ids are unique");
    }

    #[test]
    fn replies_resolve_the_call_with_the_same_id() {
        let sink = Sink::default();
        let connection = Connection::new(sink.clone());
        let first = connection.call(None, "Target.createTarget", json!({}));
        let second = connection.call(Some("S1"), "Page.navigate", json!({}));
        let ids: Vec<u64> = sink.messages().iter().map(|m| m["id"].as_u64().unwrap()).collect();
        // Answered out of order: each reply goes to its own call.
        connection.dispatch(format!(r#"{{"id":{},"error":{{"code":-32000,"message":"Cannot navigate"}}}}"#, ids[1]).as_bytes());
        connection.dispatch(format!(r#"{{"id":{},"result":{{"targetId":"T1"}}}}"#, ids[0]).as_bytes());
        let first = futures::executor::block_on(first).unwrap();
        assert_eq!(first["targetId"], "T1");
        let error = futures::executor::block_on(second).unwrap_err().to_string();
        assert_eq!(error, "Page.navigate: Cannot navigate");
    }

    #[test]
    fn events_go_to_their_session_and_browser_events_to_every_browser_handler() {
        let connection = Connection::new(Sink::default());
        let (tx, rx) = mpsc::channel();
        let page = tx.clone();
        connection.subscribe("S1", move |event| page.send(("S1", event.method)).unwrap());
        let a = tx.clone();
        let _a = connection.subscribe_browser(move |event| a.send(("browser-a", event.method)).unwrap());
        let b = tx.clone();
        let subscription_b = connection.subscribe_browser(move |event| b.send(("browser-b", event.method)).unwrap());

        connection.dispatch(br#"{"method":"Page.loadEventFired","params":{},"sessionId":"S1"}"#);
        connection.dispatch(br#"{"method":"Page.loadEventFired","params":{},"sessionId":"S2"}"#);
        connection.dispatch(br#"{"method":"Target.targetInfoChanged","params":{"targetInfo":{}}}"#);
        drop(subscription_b);
        connection.dispatch(br#"{"method":"Browser.downloadWillBegin","params":{}}"#);
        connection.unsubscribe("S1");
        connection.dispatch(br#"{"method":"Page.frameNavigated","params":{},"sessionId":"S1"}"#);

        let got: Vec<(&str, String)> = rx.try_iter().collect();
        assert_eq!(
            got,
            vec![
                ("S1", "Page.loadEventFired".to_owned()),
                ("browser-a", "Target.targetInfoChanged".to_owned()),
                ("browser-b", "Target.targetInfoChanged".to_owned()),
                ("browser-a", "Browser.downloadWillBegin".to_owned()),
            ]
        );
    }

    #[test]
    fn closing_fails_pending_calls_and_tells_handlers() {
        let connection = Connection::new(Sink::default());
        let (tx, rx) = mpsc::channel();
        connection.subscribe("S1", move |event| tx.send(event.is_closed()).unwrap());
        let call = connection.call(Some("S1"), "Page.enable", json!({}));
        // The pipe ends: the reader closes the connection.
        connection.read_from(Chunks(Vec::new()));
        assert!(connection.is_closed());
        assert!(futures::executor::block_on(call).is_err());
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![true]);
        let late = connection.call(None, "Browser.getVersion", json!({}));
        assert!(futures::executor::block_on(late).is_err(), "calls after the end fail at once");
    }
}
