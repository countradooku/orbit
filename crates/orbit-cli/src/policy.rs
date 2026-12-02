//! `orbit policy …`: check a managed policy file, list what a policy can
//! manage, and show what the running engine applies (docs/POLICY.md).

use orbit_proto::*;
use serde_json::{Map, Value, json};

use crate::conn::Conn;
use crate::error::CliError;
use crate::exec::{Ctx, Outcome};
use crate::spec::exit;

/// The commands that need no engine.
pub fn local(ctx: &Ctx, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    match path {
        ["policy", "check"] => {
            let file = ctx.env.cwd.join(args.get("file").and_then(Value::as_str).unwrap_or_default());
            let text = std::fs::read_to_string(&file)
                .map_err(|e| CliError::new(exit::ERROR, format!("Couldn’t read {}: {e}", file.display())))?;
            let policy = parse(&text, &file.display().to_string()).map_err(|e| CliError::new(exit::ERROR, e))?;
            let state = &policy.state;
            let value = state_json(state);
            if !state.problems.is_empty() {
                let list = state.problems.iter().map(|p| format!("  {p}")).collect::<Vec<_>>().join("\n");
                return Err(CliError::new(
                    exit::ERROR,
                    format!("{} would apply, except:\n{list}", file.display()),
                )
                .hint("Orbit still starts with such a policy and applies the rest; fix these before deploying it."));
            }
            Ok(Outcome::ok(value, format!("{} is a valid policy.\n{}", file.display(), describe(state))))
        }
        ["policy", "settings"] => {
            let defaults = Settings::default();
            let rows: Vec<(&str, String)> =
                MANAGED_PATHS.iter().map(|p| (*p, managed_value(p, &defaults).unwrap_or_default())).collect();
            let width = rows.iter().map(|(p, _)| p.len()).max().unwrap_or(0);
            let human = rows.iter().map(|(p, v)| format!("{p:<width$}  {v}")).collect::<Vec<_>>().join("\n");
            let value = Value::Object(
                rows.iter().map(|(p, v)| ((*p).to_owned(), serde_json::from_str(v).unwrap_or(Value::Null))).collect(),
            );
            Ok(Outcome::ok(json!({"settings": value}), human))
        }
        _ => Err(CliError::usage("Unknown policy command.")),
    }
}

/// `orbit policy show`.
pub async fn show(conn: &Conn) -> Result<Outcome, CliError> {
    let Reply::Policy(state) = conn.call(Command::Policy).await? else {
        return Err(CliError::engine("Unexpected reply."));
    };
    if !state.is_active() {
        return Ok(Outcome::ok(json!({"active": false}), format!("No managed policy. Orbit reads one from {}.", policy_path().display())));
    }
    let mut human = format!("From {}\n{}", state.source, describe(&state));
    for problem in &state.problems {
        human.push_str(&format!("\nNot applied: {problem}"));
    }
    Ok(Outcome::ok(state_json(&state), human))
}

fn state_json(state: &PolicyState) -> Value {
    json!({
        "active": state.is_active(),
        "source": state.source,
        "organization": state.organization,
        "support_url": state.support_url,
        "locked": state.locked,
        "defaults": state.defaults,
        "max_access": state.max_access.map(|a| a.label()),
        "problems": state.problems,
    })
}

fn describe(state: &PolicyState) -> String {
    let list = |paths: &[String]| if paths.is_empty() { "none".to_owned() } else { paths.join(", ") };
    let mut out = format!("Organization: {}\nLocked: {}\nDefaults: {}", state.organization, list(&state.locked), list(&state.defaults));
    if let Some(max) = state.max_access {
        out.push_str(&format!("\nMost access a thread may have: {}", max.label()));
    }
    out
}
