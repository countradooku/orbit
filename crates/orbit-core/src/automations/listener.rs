//! The webhook listener: a small HTTP/1.1 server that takes
//! `POST /hooks/<token>` and hands the request to the engine.
//!
//! Hand-rolled on tokio instead of hyper's server: it reads one request per
//! connection (headers, then a `Content-Length` body of at most
//! [`MAX_BODY`]), answers with a short JSON status and closes. Started by
//! the engine only while an automation or workflow has a webhook trigger.
//! It listens on loopback unless `ORBIT_WEBHOOK_ADDR` says otherwise; reach
//! it from outside through a tunnel or the relay.

use std::future::Future;
use std::net::SocketAddr;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use orbit_proto::WebhookRequest;

use super::webhook::MAX_BODY;

/// Headers larger than this are refused.
const MAX_HEAD: usize = 16 * 1024;

/// The address hooks are served on.
pub fn address() -> SocketAddr {
    std::env::var("ORBIT_WEBHOOK_ADDR")
        .ok()
        .and_then(|a| a.parse().ok())
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], orbit_proto::WEBHOOK_PORT)))
}

/// What the engine answers a request with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    /// A JSON object, or a page.
    pub body: String,
    /// `application/json` unless a page says otherwise.
    pub content_type: &'static str,
}

impl Answer {
    pub fn json(status: u16, outcome: &str, message: &str) -> Self {
        let body = sonic_rs::to_string(&sonic_rs::json!({"status": outcome, "message": message})).unwrap_or_default();
        Self { status, body, content_type: "application/json" }
    }

    /// A JSON body as it is.
    pub fn raw_json(status: u16, body: String) -> Self {
        Self { status, body, content_type: "application/json" }
    }

    pub fn html(status: u16, body: String) -> Self {
        Self { status, body, content_type: "text/html; charset=utf-8" }
    }
}

/// Serves `listener` until it fails; `handle` answers each request.
pub async fn serve<F, Fut>(listener: TcpListener, handle: F) -> std::io::Result<()>
where
    F: Fn(WebhookRequest) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = Answer> + Send,
{
    loop {
        let (stream, _) = listener.accept().await?;
        let handle = handle.clone();
        tokio::spawn(async move {
            let _ = connection(stream, handle).await;
        });
    }
}

async fn connection<F, Fut>(mut stream: TcpStream, handle: F) -> std::io::Result<()>
where
    F: Fn(WebhookRequest) -> Fut,
    Fut: Future<Output = Answer>,
{
    let read = tokio::time::timeout(std::time::Duration::from_secs(30), read_request(&mut stream)).await;
    let answer = match read {
        Ok(Ok(request)) => {
            if request.path.starts_with("/guest/") && matches!(request.method.as_str(), "GET" | "POST") {
                // Guest pages: the engine checks the link.
                handle(request).await
            } else if request.method != "POST" {
                Answer::json(405, "method_not_allowed", "Hooks take POST requests.")
            } else if !request.path.starts_with("/hooks/") {
                Answer::json(404, "not_found", "No hook has this address.")
            } else {
                handle(request).await
            }
        }
        Ok(Err(Refusal(status, message))) => Answer::json(status, "refused", message),
        Err(_) => Answer::json(408, "timeout", "The request took too long."),
    };
    let reason = match answer.status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        _ => "Status",
    };
    let response = format!(
        "HTTP/1.1 {} {reason}\r\ncontent-type: {}\r\ncache-control: no-store\r\nx-content-type-options: nosniff\r\nreferrer-policy: no-referrer\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        answer.status,
        answer.content_type,
        answer.body.len(),
        answer.body
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

struct Refusal(u16, &'static str);

impl From<std::io::Error> for Refusal {
    fn from(_: std::io::Error) -> Self {
        Refusal(400, "The request couldn't be read.")
    }
}

async fn read_request(stream: &mut TcpStream) -> Result<WebhookRequest, Refusal> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err(Refusal(400, "The headers are too large."));
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(Refusal(400, "The request ended early."));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| Refusal(400, "The headers aren't text."))?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let method = first.next().unwrap_or_default().to_ascii_uppercase();
    let target = first.next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    if headers.iter().any(|(k, v)| k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked")) {
        return Err(Refusal(400, "Send the body with a Content-Length."));
    }
    let length: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .map(|(_, v)| v.parse().map_err(|_| Refusal(400, "The Content-Length isn't a number.")))
        .transpose()?
        .unwrap_or(0);
    if length > MAX_BODY {
        return Err(Refusal(413, "The body is larger than 1 MB."));
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(Refusal(400, "The body ended early."));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Ok(WebhookRequest { method, path: path.to_owned(), query: query.to_owned(), headers, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn send(addr: SocketAddr, raw: &[u8]) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(raw).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    #[test]
    fn requests_are_read_and_answered() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(serve(listener, |r: WebhookRequest| async move {
                let text = format!("{} {} {} {}", r.method, r.path, r.query, String::from_utf8_lossy(&r.body));
                Answer::json(202, "accepted", &text)
            }));
            let body = r#"{"a":1}"#;
            let raw = format!("POST /hooks/tok?x=1 HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            let out = send(addr, raw.as_bytes()).await;
            assert!(out.starts_with("HTTP/1.1 202 Accepted"), "{out}");
            assert!(out.contains(r#"POST /hooks/tok x=1 {\"a\":1}"#), "{out}");
            let out = send(addr, b"GET /hooks/tok HTTP/1.1\r\n\r\n").await;
            assert!(out.starts_with("HTTP/1.1 405"), "{out}");
            let out = send(addr, b"POST /other HTTP/1.1\r\n\r\n").await;
            assert!(out.starts_with("HTTP/1.1 404"), "{out}");
            let out = send(addr, format!("POST /hooks/t HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1).as_bytes()).await;
            assert!(out.starts_with("HTTP/1.1 413"), "{out}");
        });
    }
}
