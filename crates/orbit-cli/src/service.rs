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
