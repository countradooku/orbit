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
        Reply::Host(HostReply::Share(status)) => Ok(status),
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
