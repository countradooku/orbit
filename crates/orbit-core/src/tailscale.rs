//! The `tailscale` command line: whether this machine is on a tailnet, its
//! name there, and `tailscale serve`, which puts a local listener on the
//! tailnet over HTTPS with Tailscale's certificate. The guest links' web
//! listener (`engine/guests.rs`) and the shared host's listener
//! (`orbit_net::share`) are served this way.

use orbit_proto::TailscaleStatus;

/// Runs `tailscale` with `args`; its output, or what it said went wrong.
pub async fn run(args: &[&str]) -> Result<String, String> {
    let program = if cfg!(target_os = "macos") && !which("tailscale") {
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale"
    } else {
        "tailscale"
    };
    let out = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("the tailscale CLI didn't run ({e})"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn which(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
}

/// Reads `tailscale status --json` and `tailscale serve status --json`:
/// `serving` when Tailscale forwards to `target` (`127.0.0.1:7845`), and
/// then `url` is `https://<machine>.<tailnet>.ts.net` (with `:port` when
/// `https_port` isn't 443).
pub async fn status(target: &str, https_port: u16) -> TailscaleStatus {
    let mut status = TailscaleStatus::default();
    let text = match run(&["status", "--json"]).await {
        Ok(text) => text,
        Err(e) if e.contains("didn't run") => {
            status.error = "Tailscale isn't installed here: install it from tailscale.com and sign in.".into();
            return status;
        }
        Err(e) => {
            status.installed = true;
            status.error = format!("Tailscale isn't connected: {e}");
            return status;
        }
    };
    status.installed = true;
    parse_status(&text, &mut status);
    if !status.running {
        status.error = "Tailscale isn't connected: run `tailscale up`.".into();
        return status;
    }
    if let Ok(serve) = run(&["serve", "status", "--json"]).await {
        status.serving = serve_targets(&serve, target);
    }
    if status.serving {
        status.url = https_url(&status.dns_name, https_port);
    }
    status
}

/// `https://<name>` on Tailscale serve's port.
pub fn https_url(dns_name: &str, port: u16) -> String {
    if port == 443 { format!("https://{dns_name}") } else { format!("https://{dns_name}:{port}") }
}

/// The backend state and this machine's DNS name from `tailscale status --json`.
pub fn parse_status(text: &str, status: &mut TailscaleStatus) {
    use sonic_rs::JsonValueTrait as _;
    let Ok(v) = sonic_rs::from_str::<sonic_rs::Value>(text) else { return };
    status.running = v.get("BackendState").and_then(|s| s.as_str()) == Some("Running");
    status.dns_name = v.get("Self").and_then(|s| s.get("DNSName")).and_then(|d| d.as_str()).unwrap_or_default().trim_end_matches('.').to_owned();
}

/// Whether `tailscale serve status --json` forwards to `target`
/// (`127.0.0.1:7845`; `localhost` counts for `127.0.0.1`).
pub fn serve_targets(text: &str, target: &str) -> bool {
    text.contains(target) || target.strip_prefix("127.0.0.1:").is_some_and(|port| text.contains(&format!("localhost:{port}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_names_the_machine_and_what_it_serves() {
        let mut s = TailscaleStatus::default();
        parse_status(r#"{"BackendState":"Running","Self":{"DNSName":"studio.tail1234.ts.net."}}"#, &mut s);
        assert!(s.running);
        assert_eq!(s.dns_name, "studio.tail1234.ts.net");
        assert!(serve_targets(r#"{"Web":{"studio:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:7845"}}}}}"#, "127.0.0.1:7845"));
        assert!(serve_targets(r#"{"Proxy":"http://localhost:7845"}"#, "127.0.0.1:7845"));
        assert!(serve_targets(r#"{"Proxy":"http://100.64.0.7:7878"}"#, "100.64.0.7:7878"));
        assert!(!serve_targets("{}", "127.0.0.1:7845"));
        assert_eq!(https_url("studio.tail1234.ts.net", 443), "https://studio.tail1234.ts.net");
        assert_eq!(https_url("studio.tail1234.ts.net", 8443), "https://studio.tail1234.ts.net:8443");
    }
}
