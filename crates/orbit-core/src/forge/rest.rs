//! A host's REST API with a token: Forgejo and Gitea, Azure DevOps and
//! Bitbucket Cloud, which have no CLI Orbit drives.

use sonic_rs::Value;

use super::{ForgeError, http, json};

/// One host's API: its base address and how requests authenticate.
pub(crate) struct Rest {
    /// `https://codeberg.org/api/v1`, no trailing slash.
    pub base: String,
    /// The `authorization` header; never logged.
    pub auth: String,
    /// The host's name, for errors and rate limits.
    pub host: String,
    /// What the user calls it (`Forgejo`), for errors.
    pub name: &'static str,
}

impl Rest {
    fn url(&self, path: &str) -> String {
        if path.starts_with("https://") || path.starts_with("http://") { path.to_owned() } else { format!("{}/{}", self.base, path.trim_start_matches('/')) }
    }

    /// Sends a request and returns the raw answer, following one redirect.
    pub fn raw(
        &self,
        method: &str,
        path: impl AsRef<str>,
        body: Option<String>,
        content_type: &str,
        accept: &str,
    ) -> impl std::future::Future<Output = Result<http::Response, ForgeError>> + Send + '_ {
        let url = self.url(path.as_ref());
        let (method, content_type, accept) = (method.to_owned(), content_type.to_owned(), accept.to_owned());
        async move { self.send(&method, url, body, &content_type, &accept).await }
    }

    async fn send(&self, method: &str, mut url: String, body: Option<String>, content_type: &str, accept: &str) -> Result<http::Response, ForgeError> {
        for _ in 0..2 {
            let mut headers = vec![("authorization", self.auth.clone()), ("accept", accept.to_owned())];
            if body.is_some() {
                headers.push(("content-type", content_type.to_owned()));
            }
            let response = http::send(method, &url, &headers, body.clone().map(String::into_bytes)).await?;
            match (response.status, &response.location) {
                (301 | 302 | 303 | 307 | 308, Some(location)) if method == "GET" => url = location.clone(),
                _ => return self.check(response),
            }
        }
        Err(ForgeError::Failed(format!("{} redirected too many times.", self.name)))
    }

    fn check(&self, response: http::Response) -> Result<http::Response, ForgeError> {
        match response.status {
            200..=299 => Ok(response),
            401 => Err(ForgeError::NotConfigured(format!(
                "{} rejected the token for {}. Check it in Settings › Source control › Hosts.",
                self.name, self.host
            ))),
            403 => Err(ForgeError::Failed(format!("{} refused: {}", self.name, message(&response.body).unwrap_or_else(|| "the token lacks the permission.".into())))),
            404 => Err(ForgeError::NotFound(message(&response.body).unwrap_or_else(|| format!("{} has no such thing here.", self.name)))),
            429 => Err(ForgeError::RateLimited {
                host: self.host.clone(),
                reset_ms: response.retry_after.map(|s| orbit_proto::now_ms() + s * 1000).unwrap_or(0),
            }),
            status => Err(ForgeError::Failed(match message(&response.body) {
                Some(text) => format!("{}: {text}", self.name),
                None => format!("{} answered HTTP {status}.", self.name),
            })),
        }
    }

    /// A JSON request; an empty answer reads as null.
    pub fn json(
        &self,
        method: &str,
        path: impl AsRef<str>,
        body: Option<String>,
    ) -> impl std::future::Future<Output = Result<Value, ForgeError>> + Send + '_ {
        let raw = self.raw(method, path, body, "application/json", "application/json");
        async move {
            let response = raw.await?;
            if response.body.iter().all(|b| b.is_ascii_whitespace()) {
                return Ok(Value::default());
            }
            json::parse(&response.body, self.name)
        }
    }

    pub fn get(&self, path: impl AsRef<str>) -> impl std::future::Future<Output = Result<Value, ForgeError>> + Send + '_ {
        self.json("GET", path, None)
    }

    /// A text answer (a diff).
    pub fn text(&self, path: impl AsRef<str>, accept: &str) -> impl std::future::Future<Output = Result<String, ForgeError>> + Send + '_ {
        let raw = self.raw("GET", path, None, "", accept);
        async move { Ok(String::from_utf8_lossy(&raw.await?.body).into_owned()) }
    }
}

/// The error text in a JSON error body, whatever the host calls it.
fn message(body: &[u8]) -> Option<String> {
    let v: Value = sonic_rs::from_slice(body).ok()?;
    ["message", "error/message", "errorMessage", "error"]
        .iter()
        .map(|p| json::s(&v, p))
        .find(|m| !m.is_empty())
}

/// `Basic` authentication.
pub(crate) fn basic(user: &str, password: &str) -> String {
    format!("Basic {}", http::base64(&format!("{user}:{password}")))
}
