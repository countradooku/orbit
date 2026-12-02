//! The webhook delivery inspector's records: each delivery's whole request,
//! kept beside the log in `<data>/webhook-deliveries/<automation>/` (the
//! log itself keeps only a one-line summary), the newest [`KEEP`] per
//! automation. Files are readable by their owner only, since bodies and
//! headers can carry secrets.

use std::path::{Path, PathBuf};

use orbit_proto::{AutomationId, DeliveryDetail, DeliveryId, SignatureCheck, WebhookDelivery, WebhookRequest};

/// Requests kept per automation.
pub const KEEP: usize = 100;
/// The body shown, at most.
pub const BODY_SHOWN: usize = 256 * 1024;
/// Header names whose values are masked.
const SECRET_HEADERS: &[&str] = &["authorization", "cookie", "proxy-authorization", "x-api-key"];

fn folder(data: &Path, automation: AutomationId) -> PathBuf {
    data.join("webhook-deliveries").join(automation.to_string())
}

/// Keeps a delivery's request, dropping the oldest past [`KEEP`].
pub fn keep(data: &Path, automation: AutomationId, delivery: DeliveryId, request: &WebhookRequest) {
    let dir = folder(data, automation);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let bytes = crate::automations::webhook::encode(request);
    if let Err(e) = crate::private_fs::write(&dir.join(format!("{delivery}.req")), bytes.as_bytes()) {
        log::warn!("webhooks: couldn't keep delivery {delivery}: {e}");
        return;
    }
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "req")).collect();
    if files.len() > KEEP {
        // Ids grow with time: the smallest are the oldest.
        files.sort_by_key(|p| p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<DeliveryId>().ok()).map(|d| d.0).unwrap_or(0));
        for old in &files[..files.len() - KEEP] {
            let _ = std::fs::remove_file(old);
        }
    }
}

/// A kept request.
pub fn read(data: &Path, automation: AutomationId, delivery: DeliveryId) -> Option<WebhookRequest> {
    let text = std::fs::read_to_string(folder(data, automation).join(format!("{delivery}.req"))).ok()?;
    crate::automations::webhook::decode(&text)
}

/// Forgets an automation's requests (it was deleted).
pub fn forget(data: &Path, automation: AutomationId) {
    let _ = std::fs::remove_dir_all(folder(data, automation));
}

/// Masks a secret: its first four characters, then dots.
fn mask(value: &str) -> String {
    let shown: String = value.chars().take(4).collect();
    if value.chars().count() <= 4 { "••••".to_owned() } else { format!("{shown}••••") }
}

/// The inspector's view of a delivery.
pub fn detail(
    delivery: WebhookDelivery,
    request: WebhookRequest,
    prompt: String,
    missing: Vec<String>,
    signature: SignatureCheck,
    signature_header: &str,
) -> DeliveryDetail {
    let headers = request
        .headers
        .iter()
        .map(|(k, v)| {
            let name = k.to_ascii_lowercase();
            let secret = SECRET_HEADERS.contains(&name.as_str())
                || (!signature_header.is_empty() && name == signature_header)
                || ["signature", "token", "secret"].iter().any(|w| name.contains(w));
            (name, if secret { mask(v) } else { v.clone() })
        })
        .collect();
    let body_bytes = request.body.len() as u64;
    let mut cut = request.body.len().min(BODY_SHOWN);
    while cut < request.body.len() && cut > 0 && (request.body[cut] & 0xC0) == 0x80 {
        cut -= 1;
    }
    let mut missing = missing;
    missing.dedup();
    DeliveryDetail {
        delivery,
        method: request.method,
        path: request.path,
        query: request.query,
        headers,
        body: String::from_utf8_lossy(&request.body[..cut]).into_owned(),
        body_bytes,
        prompt,
        missing,
        signature,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_requests_are_kept_and_secrets_masked() {
        let dir = tempfile::tempdir().unwrap();
        let a = AutomationId(7);
        let request = WebhookRequest {
            method: "POST".into(),
            path: "/hooks/x".into(),
            query: "ref=main".into(),
            headers: vec![("Authorization".into(), "Bearer abcdef".into()), ("x-hub-signature-256".into(), "sha256=1234567".into())],
            body: b"{\"a\":1}".to_vec(),
        };
        for i in 1..=(KEEP as u64 + 3) {
            keep(dir.path(), a, DeliveryId(i), &request);
        }
        assert!(read(dir.path(), a, DeliveryId(1)).is_none(), "the oldest go");
        assert_eq!(read(dir.path(), a, DeliveryId(KEEP as u64 + 3)).unwrap(), request);
        let d = detail(WebhookDelivery::default(), request, "p".into(), vec!["body.x".into()], SignatureCheck::Verified, "x-hub-signature-256");
        assert_eq!(d.headers[0], ("authorization".to_owned(), "Bear••••".to_owned()));
        assert_eq!(d.headers[1].1, "sha2••••");
        assert_eq!(d.body, "{\"a\":1}");
        forget(dir.path(), a);
        assert!(read(dir.path(), a, DeliveryId(KEEP as u64 + 3)).is_none());
    }
}
