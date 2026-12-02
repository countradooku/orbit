//! `orbit policy …`: check a managed policy file, list what a policy can
//! manage, and show what the running engine applies (docs/POLICY.md).
//! `orbit theme …`: the host's color scheme and themes, which every client
//! of the host shows.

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

/// `orbit theme publish|unpublish|published`: theme files the host sends
/// to clients that lack them, with their background images.
async fn published(conn: &Conn, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    let arg = |name: &str| args.get(name).and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
    let command = match path {
        ["theme", "publish"] => {
            let file = arg("file");
            let text = std::fs::read_to_string(&file).map_err(|e| CliError::usage(format!("Couldn't read {file}: {e}")))?;
            let image = arg("background");
            let background = if image.is_empty() {
                None
            } else {
                let ext = std::path::Path::new(&image).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
                let bytes = std::fs::read(&image).map_err(|e| CliError::usage(format!("Couldn't read {image}: {e}")))?;
                Some(ThemeBackground { ext, bytes })
            };
            ThemeCommand::Publish { file: text, background }
        }
        ["theme", "unpublish"] => ThemeCommand::Remove { name: arg("name") },
        _ => ThemeCommand::List,
    };
    let list = match conn.call(Command::Theme(command)).await? {
        Reply::Theme(reply) => match *reply {
            ThemeReply::List(list) => list,
            ThemeReply::Theme { theme, .. } => vec![theme],
        },
        _ => Vec::new(),
    };
    let rows: Vec<Value> = list
        .iter()
        .map(|t| json!({"name": t.name, "themes": t.themes, "background": (!t.background.is_empty()).then_some(&t.background), "bytes": t.bytes}))
        .collect();
    let text = if list.is_empty() {
        "This host publishes no themes.".to_owned()
    } else {
        list.iter()
            .map(|t| {
                let background = if t.background.is_empty() { String::new() } else { format!(" (with a {} background)", t.background.to_uppercase()) };
                format!("{}: {}{background}", t.name, t.themes.join(", "))
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok(Outcome::ok(json!({"published": rows}), text))
}

/// `orbit theme show|set|clear|publish|unpublish|published`.
pub async fn theme(conn: &Conn, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    if matches!(path, ["theme", "publish" | "unpublish" | "published"]) {
        return published(conn, path, args).await;
    }
    let mut settings = conn.state().settings.clone();
    let which = args.get("for").and_then(Value::as_str).unwrap_or("both");
    let (light, dark) = (which != "dark", which != "light");
    match path {
        ["theme", "set"] => {
            let name = args.get("name").and_then(Value::as_str).map(str::trim).unwrap_or_default();
            if name.is_empty() {
                return Err(CliError::usage("Give the theme's name."));
            }
            let a = &mut settings.appearance;
            if light {
                a.light_theme = name.to_owned();
            }
            if dark {
                a.dark_theme = name.to_owned();
            }
            match args.get("scheme").and_then(Value::as_str) {
                Some("light") => a.mode = ColorMode::Light,
                Some("dark") => a.mode = ColorMode::Dark,
                Some("system") => a.mode = ColorMode::System,
                _ => {}
            }
        }
        ["theme", "clear"] => {
            let a = &mut settings.appearance;
            if light {
                a.light_theme.clear();
            }
            if dark {
                a.dark_theme.clear();
            }
        }
        _ => {}
    }
    if path != ["theme", "show"] {
        conn.call(Command::UpdateSettings { settings: Box::new(settings.clone()) }).await?;
    }
    let a = &settings.appearance;
    let name = |n: &str, own: &str| if n.is_empty() { own.to_owned() } else { n.to_owned() };
    let scheme = match a.mode {
        ColorMode::System => "system",
        ColorMode::Light => "light",
        ColorMode::Dark => "dark",
    };
    let (light, dark) = (name(&a.light_theme, "Orbit Light"), name(&a.dark_theme, "Orbit Dark"));
    Ok(Outcome::ok(
        json!({"scheme": scheme, "light": light, "dark": dark}),
        format!("Scheme: {scheme}\nLight: {light}\nDark: {dark}"),
    ))
}
