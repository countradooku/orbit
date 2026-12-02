//! `orbit service`: the background host as a login service (a systemd user
//! unit, a launch agent, or a sign-in item on Windows; see
//! `orbit_net::service`). Works without a running engine. Not an MCP tool:
//! what starts at login is for the owner, and it is refused inside an
//! agent's thread.

use serde_json::{Map, Value, json};

use crate::error::CliError;
use crate::exec::{Ctx, Origin, Outcome};

fn s<'a>(args: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Value::as_str).filter(|v| !v.is_empty())
}

fn state_json(state: &orbit_net::service::ServiceState) -> Value {
    json!({"installed": state.installed, "running": state.running, "kind": state.kind, "location": state.location})
}

fn human(state: &orbit_net::service::ServiceState) -> String {
    if !state.installed {
        return format!(
            "Not installed. `orbit service install` starts Orbit’s background host when you log in ({}).",
            state.kind
        );
    }
    let running = match state.running {
        Some(true) => "running",
        Some(false) => "not running now",
        None => "starts at sign-in",
    };
    format!("Installed as a {} ({running}).\n{}", state.kind, state.location)
}

pub fn run(ctx: &Ctx, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    if path != ["service", "status"] && (ctx.origin != Origin::Cli || ctx.env.thread.is_some()) {
        return Err(CliError::usage("The login service can’t be changed from inside an agent’s thread. Run `orbit service` in your own terminal."));
    }
    let data_dir = crate::conn::data_dir(&ctx.global, &ctx.env);
    let host = s(args, "orbitd").map(|p| ctx.env.cwd.join(p));
    let (plan, target) = orbit_net::service::here(host, &data_dir).map_err(CliError::unavailable)?;
    let runner = orbit_net::service::System;
    let state = match path {
        ["service", "install"] => orbit_net::service::install(&plan, &target, &runner).map_err(CliError::engine)?,
        ["service", "uninstall"] => orbit_net::service::uninstall(&plan, &target, &runner).map_err(CliError::engine)?,
        _ => orbit_net::service::status(&plan, &target, &runner),
    };
    let mut value = state_json(&state);
    value["command"] = json!(plan.command);
    Ok(Outcome::ok(json!({"service": value}), human(&state)))
}

/// `orbit host update`: runs the app's own updater without a window
/// (`orbit-desktop --orbit-update …`), from the same folder as this
/// program, so the host's Orbit updates as one.
pub fn host_update(args: &Map<String, Value>) -> Result<Outcome, CliError> {
    let exe = std::env::current_exe().map_err(|e| CliError::engine(format!("Couldn’t find this program: {e}")))?;
    let name = if cfg!(windows) { "orbit-desktop.exe" } else { "orbit-desktop" };
    let candidates = [
        exe.parent().map(|d| d.join(name)),
        // Inside a macOS bundle the CLI sits beside the app's program.
        exe.parent().and_then(|d| d.parent()).map(|d| d.join("MacOS").join(name)),
    ];
    let app = candidates
        .into_iter()
        .flatten()
        .find(|p| p.is_file())
        .ok_or_else(|| CliError::unavailable(format!("{name} isn’t next to orbit, so this copy can’t update itself.")).hint("Install Orbit from a release (a folder or bundle with orbit-desktop, orbit and orbitd)."))?;
    let mut command = std::process::Command::new(&app);
    command.arg("--orbit-update");
    if let Some(version) = args.get("version").and_then(Value::as_str).filter(|v| !v.is_empty()) {
        command.arg(version);
    }
    if let Some(channel) = args.get("channel").and_then(Value::as_str) {
        command.args(["--channel", channel]);
    }
    if args.get("allow-downgrade").and_then(Value::as_bool) == Some(true) {
        command.arg("--allow-downgrade");
    }
    if args.get("check").and_then(Value::as_bool) == Some(true) {
        command.arg("--check");
    }
    let out = command.output().map_err(|e| CliError::engine(format!("Couldn’t run {}: {e}", app.display())))?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let error = String::from_utf8_lossy(&out.stderr).trim().trim_start_matches("error: ").to_owned();
    if !out.status.success() {
        let code = if out.status.code() == Some(2) { crate::spec::exit::USAGE } else { crate::spec::exit::FAILED };
        return Err(CliError::new(code, if error.is_empty() { "The update failed.".to_owned() } else { error }));
    }
    let said = said.lines().last().unwrap_or_default().to_owned();
    Ok(Outcome::ok(serde_json::json!({"result": said}), said))
}

#[cfg(test)]
mod tests {
    #[test]
    fn status_reads_plainly() {
        let mut state = orbit_net::service::ServiceState { kind: "launch agent".into(), location: "/x.plist".into(), ..Default::default() };
        assert!(super::human(&state).starts_with("Not installed."));
        state.installed = true;
        state.running = Some(true);
        assert_eq!(super::human(&state), "Installed as a launch agent (running).\n/x.plist");
    }
}
