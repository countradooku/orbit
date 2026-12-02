//! `orbit pair`: a pairing link and QR code for another device, from the
//! background host's sharing (Settings › Hosts › Share this computer), with
//! the same rules as the window: a fresh code for one device, ten minutes,
//! and the person at this computer allows the device once both screens
//! show the same six digits.
//!
//! Letting a device in is for the owner, never an agent: the command is no
//! MCP tool, and it is refused inside an agent's thread (`ORBIT_THREAD`).
//! It asks to allow the device only when it runs in a terminal; otherwise
//! the request waits in the window.

use std::io::{IsTerminal as _, Write};
use std::time::Duration;

use orbit_proto::*;
use serde_json::{Map, Value, json};

use crate::conn::Conn;
use crate::error::CliError;
use crate::exec::{Ctx, Origin, Outcome};
use crate::render::ago_or_in;

async fn share(conn: &Conn, command: ShareCommand) -> Result<ShareStatus, CliError> {
    match conn.call(Command::Host(HostCommand::Share(command))).await? {
        Reply::Host(HostReply::Share(status)) => Ok(*status),
        _ => Err(CliError::engine("Unexpected reply from the engine.")),
    }
}

/// The link as a QR code drawn with half blocks, two modules a line, with
/// the quiet zone scanners need. `ansi` paints it black on white, whatever
/// the terminal's colors.
pub fn qr_text(link: &str, ansi: bool) -> String {
    use qrcode::render::unicode::Dense1x2;
    let Ok(code) = qrcode::QrCode::new(link.as_bytes()) else { return String::new() };
    let art = code.render::<Dense1x2>().dark_color(Dense1x2::Dark).light_color(Dense1x2::Light).build();
    if !ansi {
        return art;
    }
    art.lines().map(|line| format!("\x1b[30;107m{line}\x1b[0m\n")).collect()
}

pub async fn run(ctx: &Ctx, conn: &Conn, args: &Map<String, Value>, out: &mut dyn Write) -> Result<Outcome, CliError> {
    if ctx.origin != Origin::Cli || ctx.env.thread.is_some() {
        return Err(CliError::usage("Devices can’t be paired from inside an agent’s thread. Run `orbit pair` in your own terminal."));
    }
    let status = share(conn, ShareCommand::Status).await?;
    if !status.enabled {
        return Err(CliError::unavailable("This computer isn’t shared.")
            .hint("Turn on Settings › Hosts › Share this computer in Orbit, then run `orbit pair` again."));
    }
    let Some(host) = orbit_net::share::pair_host(&status) else {
        return Err(CliError::unavailable(format!("There is no address to pair on (listening on “{}”).", status.listen)));
    };
    let status = share(conn, ShareCommand::NewCode).await?;
    let Some(code) = status.code.clone() else { return Err(CliError::engine("The host gave no pairing code.")) };
    let link = orbit_net::share::pair_link(&host, &code.code, &status.key);
    let fingerprint = orbit_net::noise::parse_key(&status.key).map(|k| orbit_net::noise::fingerprint(&k)).unwrap_or_default();
    let value = json!({"link": link, "host": host, "code": code.code, "expires_ms": code.expires_ms, "key": status.key, "fingerprint": fingerprint});
    let interactive = std::io::stdout().is_terminal();
    let wait = !ctx.json() && !args.get("no-wait").and_then(Value::as_bool).unwrap_or(false);
    let summary = format!(
        "{}\n{link}\n\nCode {} · one device · expires {}\nOn the other device: scan the code, or open the link (or paste it into Add host).",
        qr_text(&link, interactive),
        code.code,
        ago_or_in(code.expires_ms),
    );
    if !wait {
        return Ok(Outcome::ok(value, summary));
    }
    let _ = writeln!(out, "{summary}\n\nWaiting for the device… (Ctrl+C stops waiting; the code keeps working)");
    let _ = out.flush();
    let devices = status.devices.len();
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let status = share(conn, ShareCommand::Status).await?;
        if let Some(request) = status.pending.first() {
            let _ = writeln!(out, "\n“{}” ({}) asks to pair. It shows {}.", request.device, request.from, request.verify);
            if !std::io::stdin().is_terminal() {
                return Ok(Outcome::ok(
                    json!({"link": link, "request": request.device, "verify": request.verify, "decided": false}),
                    "If the digits match, allow it in Orbit (Settings › Hosts).".to_owned(),
                ));
            }
            let _ = write!(out, "Do the digits match? Allow it [y/N] ");
            let _ = out.flush();
            let accept = read_answer().await;
            share(conn, ShareCommand::Confirm { request: request.id, accept }).await?;
            let human = match accept {
                true => format!("Paired “{}”. It can use this computer’s agents until you remove it in Settings › Hosts.", request.device),
                false => format!("Turned “{}” away.", request.device),
            };
            return Ok(Outcome::ok(json!({"link": link, "request": request.device, "accepted": accept}), human));
        }
        // Allowed in the window meanwhile: the code is used up.
        if status.code.is_none() && status.devices.len() > devices {
            return Ok(Outcome::ok(json!({"link": link, "accepted": true}), "Paired (allowed in Orbit).".to_owned()));
        }
        if status.code.as_ref().is_none_or(|c| c.code != code.code) || now_ms() >= code.expires_ms {
            return Err(CliError::unavailable("The code expired or was replaced; run `orbit pair` for a new one."));
        }
    }
}

/// `orbit host status|devices|revoke`: a headless host administered from
/// its own terminal. Like pairing, for the owner only.
pub async fn host(ctx: &Ctx, conn: &Conn, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    if ctx.origin != Origin::Cli || ctx.env.thread.is_some() {
        return Err(CliError::usage("The host is administered from your own terminal, not from inside an agent's thread."));
    }
    let status = share(conn, ShareCommand::Status).await?;
    let device_json = |d: &PairedDevice| {
        json!({"id": d.id, "name": d.name, "paired_ms": d.paired_ms, "last_seen_ms": (d.last_seen_ms > 0).then_some(d.last_seen_ms), "connected": d.connected})
    };
    match path {
        ["host", "status"] => {
            let endpoint = conn.target.endpoint.clone();
            let fingerprint = orbit_net::noise::parse_key(&status.key).map(|k| orbit_net::noise::fingerprint(&k)).unwrap_or_default();
            let addresses: Vec<Value> = status
                .addresses
                .iter()
                .map(|a| json!({"ip": a.ip, "label": a.label, "encrypted_network": a.encrypted, "url": share_url(&a.ip, &status.listen)}))
                .collect();
            let value = json!({
                "version": endpoint.as_ref().map(|e| e.version.clone()),
                "kind": endpoint.as_ref().map(|e| e.kind.clone()),
                "protocol": PROTOCOL_VERSION,
                "shared": status.enabled,
                "listen": status.listen,
                "error": status.error,
                "addresses": addresses,
                "fingerprint": fingerprint,
                "devices": status.devices.iter().map(device_json).collect::<Vec<_>>(),
                "pending": status.pending.iter().map(|p| json!({"device": p.device, "from": p.from, "verify": p.verify})).collect::<Vec<_>>(),
            });
            let mut human = String::new();
            if let Some(e) = &endpoint {
                human.push_str(&format!("Orbit {} ({}), protocol {PROTOCOL_VERSION}\n", e.version, e.kind));
            }
            if status.enabled {
                human.push_str(&format!("Shared on {}", status.listen));
                if let Some(error) = &status.error {
                    human.push_str(&format!(" — not listening: {error}"));
                }
                human.push('\n');
                for a in &status.addresses {
                    let note = if a.encrypted { " (the network encrypts too)" } else { "" };
                    human.push_str(&format!("  {:<14} {}{note}\n", a.label, share_url(&a.ip, &status.listen)));
                }
                if !fingerprint.is_empty() {
                    human.push_str(&format!("Key fingerprint {fingerprint}: devices pin it when they pair.\n"));
                }
            } else {
                human.push_str("Not shared: other devices can't reach this host. Turn on Settings › Hosts › Share this computer, or run orbitd --listen.\n");
            }
            human.push_str(&format!("{} paired device{}; `orbit host devices` lists them.", status.devices.len(), if status.devices.len() == 1 { "" } else { "s" }));
            Ok(Outcome::ok(value, human))
        }
        ["host", "devices"] => {
            let human = if status.devices.is_empty() {
                "No paired devices. Pair one with `orbit pair`.".to_owned()
            } else {
                status
                    .devices
                    .iter()
                    .map(|d| {
                        let seen = if d.connected {
                            "connected now".to_owned()
                        } else if d.last_seen_ms > 0 {
                            format!("seen {}", ago_or_in(d.last_seen_ms))
                        } else {
                            "never connected".to_owned()
                        };
                        format!("{}  {:<20} paired {}, {seen}", d.id, d.name, ago_or_in(d.paired_ms))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(Outcome::ok(json!(status.devices.iter().map(device_json).collect::<Vec<_>>()), human))
        }
        ["host", "revoke"] => {
            let wanted = args.get("device").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
            let matches: Vec<&PairedDevice> =
                status.devices.iter().filter(|d| d.id == wanted || d.name.eq_ignore_ascii_case(&wanted) || (!wanted.is_empty() && d.id.ends_with(&wanted))).collect();
            let device = match matches.as_slice() {
                [one] => (*one).clone(),
                [] => return Err(CliError::not_found(format!("No paired device matches “{wanted}”.")).hint("See them with `orbit host devices`.")),
                _ => return Err(CliError::usage(format!("“{wanted}” matches {} devices: give its id.", matches.len()))),
            };
            share(conn, ShareCommand::Revoke { device: device.id.clone() }).await?;
            Ok(Outcome::ok(json!({"id": device.id, "name": device.name, "revoked": true}), format!("Removed “{}”: its connections closed and it must pair again.", device.name)))
        }
        _ => Err(CliError::usage("Unknown host command.")),
    }
}

/// `orbit guest …` and `orbit host tailscale`.
pub async fn guests(ctx: &Ctx, conn: &Conn, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    if ctx.origin != Origin::Cli || ctx.env.thread.is_some() {
        return Err(CliError::usage("Guests are let in from your own terminal, not from inside an agent's thread."));
    }
    let link_json = |l: &GuestLink| {
        json!({"id": l.id, "thread": l.thread.to_string(), "label": l.label, "reply": l.reply, "created_ms": l.created_ms, "expires_ms": l.expires_ms, "last_seen_ms": (l.last_seen_ms > 0).then_some(l.last_seen_ms)})
    };
    let s = |name: &str| args.get(name).and_then(Value::as_str).filter(|v| !v.is_empty());
    match path {
        ["guest", "create"] => {
            let thread = crate::select::thread(&conn.state(), &ctx.env, s("thread").unwrap_or_default())?;
            let hours = args.get("hours").and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|t| t.parse().ok()))).unwrap_or(24) as u32;
            let reply = args.get("view-only").and_then(Value::as_bool) != Some(true);
            let command = GuestCommand::Create { thread, label: s("label").unwrap_or_default().to_owned(), reply, hours };
            let Reply::Host(HostReply::Guest(GuestReply::Created { link, url })) = conn.call(Command::Host(HostCommand::Guest(command))).await? else {
                return Err(CliError::engine("Unexpected reply from the engine."));
            };
            let reach = if url.starts_with("https://") { "Anyone on your tailnet with it can open it." } else { "It works on this computer only: turn on `orbit host tailscale on` to reach guests on your tailnet." };
            let human = format!("{url}\n\n{} · {} · expires {}. {reach}", link.id, if link.reply { "can write" } else { "view only" }, ago_or_in(link.expires_ms));
            let mut value = link_json(&link);
            value["url"] = json!(url);
            Ok(Outcome::ok(value, human))
        }
        ["guest", "list"] => {
            let thread = match s("thread") {
                Some(t) => Some(crate::select::thread(&conn.state(), &ctx.env, t)?),
                None => None,
            };
            let Reply::Host(HostReply::Guest(GuestReply::Links(list))) = conn.call(Command::Host(HostCommand::Guest(GuestCommand::List { thread }))).await? else {
                return Err(CliError::engine("Unexpected reply from the engine."));
            };
            let human = if list.is_empty() {
                "No guest links.".to_owned()
            } else {
                list.iter()
                    .map(|l| format!("{}  {}  {:<12} {}  expires {}", l.id, l.thread, if l.label.is_empty() { "—" } else { &l.label }, if l.reply { "can write" } else { "view only" }, ago_or_in(l.expires_ms)))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(Outcome::ok(json!(list.iter().map(link_json).collect::<Vec<_>>()), human))
        }
        ["guest", "revoke"] => {
            let id = s("id").unwrap_or_default().to_owned();
            conn.call(Command::Host(HostCommand::Guest(GuestCommand::Revoke { id: id.clone() }))).await?;
            Ok(Outcome::ok(json!({"id": id, "revoked": true}), format!("Revoked {id}.")))
        }
        ["host", "tailscale"] => {
            let command = match s("action").unwrap_or("status") {
                "on" => TailscaleCommand::Serve { on: true },
                "off" => TailscaleCommand::Serve { on: false },
                _ => TailscaleCommand::Status,
            };
            let Reply::Host(HostReply::Tailscale(t)) = conn.call(Command::Host(HostCommand::Tailscale(command))).await? else {
                return Err(CliError::engine("Unexpected reply from the engine."));
            };
            let human = if !t.error.is_empty() {
                t.error.clone()
            } else if t.serving {
                format!("Serving on {} (guest links and webhooks, HTTPS on your tailnet).", t.url)
            } else {
                format!("Tailscale runs as {}; not serving. `orbit host tailscale on` turns it on.", t.dns_name)
            };
            Ok(Outcome::ok(
                json!({"installed": t.installed, "running": t.running, "dns_name": t.dns_name, "serving": t.serving, "url": t.url, "error": (!t.error.is_empty()).then_some(&t.error)}),
                human,
            ))
        }
        _ => Err(CliError::usage("Unknown command.")),
    }
}

/// The address a device would use: `ws://ip:port/`.
fn share_url(ip: &str, listen: &str) -> String {
    let port = listen.rsplit(':').next().unwrap_or_default();
    let host = if ip.contains(':') { format!("[{ip}]") } else { ip.to_owned() };
    format!("ws://{host}:{port}/")
}

/// A yes from standard input (off the runtime: reading blocks).
async fn read_answer() -> bool {
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).is_ok() && matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    })
    .await
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn device_addresses_carry_the_listening_port() {
        assert_eq!(super::share_url("100.64.0.2", "0.0.0.0:7840"), "ws://100.64.0.2:7840/");
        assert_eq!(super::share_url("fd7a::1", "[::]:7840"), "ws://[fd7a::1]:7840/");
    }

    #[test]
    fn the_qr_code_has_a_quiet_zone_and_paints_black_on_white_in_a_terminal() {
        let link = orbit_net::share::pair_link("ws://100.101.102.103:7840/", "ABCD-EFGH", &"ab".repeat(32));
        let plain = super::qr_text(&link, false);
        let lines: Vec<&str> = plain.lines().collect();
        assert!(lines.len() > 10);
        assert!(lines[0].chars().all(|c| c == ' '), "the quiet zone: {:?}", lines[0]);
        assert!(plain.contains('█') || plain.contains('▀') || plain.contains('▄'));
        let painted = super::qr_text(&link, true);
        assert!(painted.lines().all(|l| l.starts_with("\x1b[30;107m") && l.ends_with("\x1b[0m")));
    }
}
