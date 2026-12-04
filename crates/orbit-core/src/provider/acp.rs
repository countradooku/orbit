//! Agent Client Protocol adapter: one ACP agent process per thread session,
//! JSON-RPC 2.0 over stdio (newline-delimited).
//!
//! Any ACP agent works: Gemini CLI, Qwen Code, Grok, Kiro, Cursor's
//! `cursor-agent`, Goose and the agents in the ACP registry. An instance
//! names the command and arguments ([`orbit_proto::ProviderInstance`]);
//! [`super::presets`] lists the known ones.
//!
//! * **Handshake.** `initialize` with protocol version 1. Orbit advertises
//!   no file system or terminal capabilities: the agent uses its own, inside
//!   the thread's worktree and process tree, so there is no second,
//!   client-side sandbox to keep consistent. The answer is read by its
//!   shape, not its number: some agents report version 2 with version 1's
//!   fields, and work. An agent that answers in ACP version 2's shape
//!   (`info` and `capabilities`) is stopped with a clear message ([`v2_only`]):
//!   version 2 is still a draft that redesigns the turn (it ends with a
//!   `state_update`, messages carry ids, `tool_call` and `session/load` are
//!   gone), and no agent ships it, so Orbit speaks version 1 until it settles.
//! * **Sessions.** `session/new`; an existing session is reopened with
//!   `session/resume` when the agent advertises it, else `session/load`
//!   (whose history replay is ignored: the timeline already has it), else a
//!   new session with a notice. An agent that asks to authenticate is
//!   authenticated with its own browser/agent method; methods that need a
//!   terminal or an API key produce a clear message instead.
//! * **Terminal sign-in.** An agent whose sign-in runs in a terminal (an
//!   auth method of type `terminal`, or the older `_meta["terminal-auth"]`)
//!   is signed in from its card: [`terminal_login`] asks it for the method
//!   (advertising terminal sign-in only for that handshake), and the engine
//!   runs the agent's own command line with the method's arguments in a
//!   terminal the user watches. A zero exit status is a sign-in.
//! * **Models, modes, options** come from the session (`configOptions`, or
//!   the older `models` / `modes`). An agent without a model list still
//!   shows one "Default model" entry so it can be picked.
//! * **Cancel is acknowledged, not assumed** (T3 Code §3c bug 1): Stop sends
//!   `session/cancel`, answers every open permission request `cancelled`
//!   (as the spec requires) and keeps the turn open until the agent's
//!   `session/prompt` returns `stopReason: "cancelled"`. Only if it never
//!   does within 10 seconds is the process killed.
//! * **"Allow for session" never silently degrades** (T3 Code bug): it uses
//!   the agent's `allow_always` option when there is one; otherwise the
//!   adapter remembers the grant itself and answers identical requests for
//!   the rest of the session.
//! * **Changed files are always named** (T3 Code #42025): paths come from
//!   diffs, `locations` and `rawInput`, merged across updates.
//! * ACP has no steering: a steer waits for the running turn and is sent as
//!   the next prompt (except Kiro's, see [`flavour`]).
//! * **Flavours.** Grok, Kiro, fx and Antigravity each bend the spec in
//!   their own way; [`flavour`] says how and how Orbit meets it.

pub(crate) mod flavour;
pub(crate) mod map;
mod session;

use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_proto::*;
use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value, json};

use super::jsonrpc::{Pipe, common_install_dirs, resolve_command};
use super::{EventSender, SessionHandle, SessionSpec};

/// The probe never takes longer than this. ACP agents launched through
/// `npx` can take a while on a cold cache.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// The ACP protocol version Orbit speaks.
pub const PROTOCOL_VERSION: u64 = 1;

pub fn start(spec: SessionSpec, events: EventSender) -> SessionHandle {
    let (input, rx) = crossfire::mpsc::bounded_blocking_async(64);
    tokio::spawn(session::run(spec, events, rx));
    SessionHandle { input }
}

pub(crate) fn initialize_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": "orbit", "title": "Orbit", "version": env!("CARGO_PKG_VERSION")}
    })
}

/// Whether an `initialize` result is in ACP version 2's shape only (`info`
/// and `capabilities`, none of version 1's `agentInfo` or
/// `agentCapabilities`): such an agent can't run a version 1 session.
pub(crate) fn v2_only(result: &Value) -> bool {
    let v1 = result.get("agentCapabilities").is_some() || result.get("agentInfo").is_some();
    let v2 = result.get("capabilities").is_some() || result.get("info").is_some();
    v2 && !v1
}

/// Why an agent that only speaks ACP version 2 can't be used.
pub(crate) fn v2_message(name: &str) -> String {
    format!(
        "{name} speaks only version 2 of the Agent Client Protocol, a draft Orbit doesn't support yet. Use a version of {name} that speaks version 1."
    )
}

/// The agent's binary; `binary` is a path or a command name.
pub(crate) fn resolve(binary: Option<&Path>) -> Option<PathBuf> {
    binary.and_then(|b| resolve_command(Some(b), "", &common_install_dirs()))
}

/// [`super::not_found`] for an agent run by a command of the user's
/// choosing: its card's field is Program, and the command names it.
pub(crate) fn not_found(binary: Option<&Path>, shown: super::Shown) -> String {
    let place = match shown {
        super::Shown::Check => "",
        super::Shown::Error => " in Settings › Agents",
    };
    match binary {
        Some(b) => format!("{} wasn’t found. Install the agent, or check its program{place}.", b.display()),
        None if shown == super::Shown::Check => "Set the program that runs it.".to_owned(),
        None => format!("This agent has no program set. Set one{place}."),
    }
}

/// How an agent signs in in a terminal: arguments and environment added to
/// its own command line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalLogin {
    /// The method's name, as the agent gives it.
    pub name: String,
    /// The agent's program (resolved) and its configured arguments.
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Variables added to the agent's environment for the sign-in.
    pub env: Vec<(String, String)>,
}

/// The terminal sign-in an `initialize` result offers, if any: the first
/// auth method of type `terminal`, else one carrying the older
/// `_meta["terminal-auth"]` (whose own `args` replace the agent's).
pub(crate) fn terminal_method(result: &Value, program: &Path, configured: &[String]) -> Option<TerminalLogin> {
    let strings = |value: Option<&Value>| -> Vec<String> {
        value
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    };
    // `env` is a map, or a list of `{name, value}`.
    let env = |value: Option<&Value>| -> Vec<(String, String)> {
        let Some(value) = value else { return Vec::new() };
        if let Some(list) = value.as_array() {
            return list.iter().filter_map(|v| Some((map::str_of(v, "name")?, map::str_of(v, "value")?))).collect();
        }
        value
            .as_object()
            .map(|o| o.iter().filter_map(|(k, v)| Some((k.to_owned(), v.as_str()?.to_owned()))).collect())
            .unwrap_or_default()
    };
    let methods: Vec<&Value> = map::array(result, "authMethods").collect();
    let name_of = |m: &Value| map::str_of(m, "name").or_else(|| map::str_of(m, "id")).unwrap_or_else(|| "Sign in".into());
    if let Some(m) = methods.iter().find(|m| map::str_of(m, "type").as_deref() == Some("terminal")) {
        let mut args = configured.to_vec();
        args.extend(strings(m.get("args")));
        return Some(TerminalLogin { name: name_of(m), program: program.to_owned(), args, env: env(m.get("env")) });
    }
    methods.iter().find_map(|m| {
        let meta = m.get("_meta")?.get("terminal-auth")?;
        let program = map::str_of(meta, "command").map(PathBuf::from).unwrap_or_else(|| program.to_owned());
        Some(TerminalLogin { name: map::str_of(meta, "label").unwrap_or_else(|| name_of(m)), program, args: strings(meta.get("args")), env: env(meta.get("env")) })
    })
}

/// Starts the agent, asks it how it signs in (advertising terminal sign-in
/// for this handshake only) and stops it.
pub async fn terminal_login(binary: Option<PathBuf>, args: &[String], env: &[(String, String)]) -> Result<TerminalLogin, String> {
    let path = resolve(binary.as_deref()).ok_or_else(|| not_found(binary.as_deref(), super::Shown::Error))?;
    let params = json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {
            "fs": {"readTextFile": false, "writeTextFile": false},
            "terminal": false,
            "auth": {"terminal": true},
            "_meta": {"terminal-auth": true}
        },
        "clientInfo": {"name": "orbit", "title": "Orbit", "version": env!("CARGO_PKG_VERSION")}
    });
    let result = initialize(&path, args, env, &params).await?;
    terminal_method(&result, &path, args).ok_or_else(|| "This agent doesn’t offer a sign-in in a terminal. Sign in the way its documentation says.".to_owned())
}

/// Starts the agent at `path`, sends `initialize` and returns its result.
async fn initialize(path: &Path, args: &[String], env: &[(String, String)], params: &Value) -> Result<Value, String> {
    let cwd = std::env::temp_dir();
    let (mut pipe, mut lines) =
        Pipe::spawn("The agent", path, args, &cwd, env, true).map_err(|err| format!("Couldn't start the agent: {err}"))?;
    let id = pipe.request("initialize", params);
    let exchange = async {
        while let Some(line) = lines.recv().await {
            let Ok(message) = sonic_rs::from_slice::<Value>(&line) else { continue };
            if message.get("method").is_some() {
                if let Some(raw) = message.get("id") {
                    let raw = sonic_rs::to_string(raw).unwrap_or_default();
                    pipe.respond_error(&raw, -32601, "Orbit is only probing");
                }
                continue;
            }
            if message.get("id").and_then(|v| v.as_u64()) == Some(id) {
                return Some(message);
            }
        }
        None
    };
    match tokio::time::timeout(PROBE_TIMEOUT, exchange).await {
        Ok(Some(message)) => {
            if let Some(error) = message.get("error") {
                let text = error.get("message").and_then(|m| m.as_str()).unwrap_or("unknown error");
                return Err(format!("The agent rejected the handshake: {text}"));
            }
            Ok(message.get("result").cloned().unwrap_or_default())
        }
        Ok(None) => Err(pipe.exit_reason().await),
        Err(_) => Err(format!("The agent didn't answer within {} seconds.", PROBE_TIMEOUT.as_secs())),
    }
}

/// Detects an ACP agent: starts it, reads `initialize`, and stops it. It
/// never creates a session (which some agents would keep in their history).
pub async fn probe(binary: Option<PathBuf>, args: &[String], env: &[(String, String)]) -> ProviderInfo {
    let base = ProviderInfo {
        kind: ProviderKind::Acp,
        binary: binary.as_ref().map(|b| b.display().to_string()),
        models: vec![map::default_model(Vec::new())],
        modes: vec![ModeInfo { mode: Mode::Build, label: "Build".into(), description: None }],
        ..Default::default()
    };
    let Some(path) = resolve(binary.as_deref()) else {
        return ProviderInfo { models: Vec::new(), message: Some(not_found(binary.as_deref(), super::Shown::Check)), ..base };
    };
    let base = ProviderInfo { installed: true, binary: Some(path.display().to_string()), ..base };
    let result = match initialize(&path, args, env, &initialize_params()).await {
        Ok(result) => result,
        Err(message) => return ProviderInfo { message: Some(message), ..base },
    };
    if v2_only(&result) {
        let version = result.get("info").and_then(|i| map::str_of(i, "version"));
        return ProviderInfo { version, message: Some(v2_message("The agent")), ..base };
    }
    let version = result.get("agentInfo").and_then(|i| map::str_of(i, "version"));
    ProviderInfo { version, ..base }
}
